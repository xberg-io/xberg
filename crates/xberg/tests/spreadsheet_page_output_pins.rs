//! Output pins for the formats whose tables and pages are assembled from one parsed grid (#3868).
//!
//! Each fixture is extracted with and without `pages.extract_pages`; content, tables, pages and
//! metadata must reproduce the pinned digests, so a change that moves or borrows data instead of
//! cloning it cannot alter the output.

#![allow(clippy::print_stdout, clippy::print_stderr)] // ~keep: PIN_PRINT=1 prints digests to regenerate the table
#![cfg(all(feature = "office", feature = "excel", feature = "tokio-runtime"))]

use xberg::core::config::ExtractionConfig;

mod helpers;
use helpers::extract_bytes_document;

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[derive(Debug, PartialEq, Eq)]
struct Pin {
    content_len: usize,
    content: u64,
    tables: usize,
    tables_digest: u64,
    pages: usize,
    pages_digest: u64,
    metadata: u64,
}

fn pin_of(doc: &xberg::ExtractedDocument) -> Pin {
    let json = |value: &dyn erased_json::Json| fnv1a(value.to_json().as_bytes());
    Pin {
        content_len: doc.content.len(),
        content: fnv1a(doc.content.as_bytes()),
        tables: doc.tables.len(),
        tables_digest: json(&doc.tables.iter().map(|table| table.as_ref()).collect::<Vec<_>>()),
        pages: doc.pages.as_ref().map_or(0, Vec::len),
        pages_digest: json(&doc.pages),
        metadata: json(&doc.metadata),
    }
}

mod erased_json {
    pub trait Json {
        fn to_json(&self) -> String;
    }
    impl<T: serde::Serialize> Json for T {
        fn to_json(&self) -> String {
            serde_json::to_string(self).expect("serialize")
        }
    }
}

fn config(extract_pages: bool) -> ExtractionConfig {
    let mut config = ExtractionConfig::default();
    config.pages.get_or_insert_with(Default::default).extract_pages = extract_pages;
    config
}

fn fixture(relative: &str) -> Option<Vec<u8>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../test_documents")
        .join(relative);
    std::fs::read(path).ok()
}

fn extract(bytes: &[u8], mime: &str, extract_pages: bool) -> Pin {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let doc = runtime
        .block_on(extract_bytes_document(bytes, mime, &config(extract_pages)))
        .expect("extract");
    pin_of(&doc)
}

fn check(label: &str, bytes: &[u8], mime: &str, with_pages: Pin, without_pages: Pin) {
    let (with, without) = (extract(bytes, mime, true), extract(bytes, mime, false));
    if std::env::var_os("PIN_PRINT").is_some() {
        println!("PIN {label} with => {with:?}");
        println!("PIN {label} without => {without:?}");
    }
    assert_eq!(with, with_pages, "pinned output (extract_pages) changed for {label}");
    assert_eq!(
        without, without_pages,
        "pinned output (default pages) changed for {label}"
    );
}

macro_rules! pins {
    ($( $name:ident: $path:literal, $mime:literal => $with:expr, $without:expr; )*) => {
        $(
            #[test]
            fn $name() {
                let Some(bytes) = fixture($path) else {
                    panic!("fixture {} missing; the pin would pass vacuously", $path);
                };
                check($path, &bytes, $mime, $with, $without);
            }
        )*
    };
}

const P: fn(usize, u64, usize, u64, usize, u64, u64) -> Pin =
    |content_len, content, tables, tables_digest, pages, pages_digest, metadata| Pin {
        content_len,
        content,
        tables,
        tables_digest,
        pages,
        pages_digest,
        metadata,
    };

pins! {
    xlsx_multi_sheet: "xlsx/excel_multi_sheet.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => P(102, 9590823218354962587, 2, 12771474488264541112, 2, 5634663921554050465, 17810363697186030722), P(102, 9590823218354962587, 2, 12771474488264541112, 0, 6601085983368743140, 17810363697186030722);
    xlsx_department_budget: "xlsx/department_budget_2026.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => P(478, 8898471169024026506, 1, 5984196155152409752, 1, 2034595847883416010, 9858201606189777117), P(478, 8898471169024026506, 1, 5984196155152409752, 0, 6601085983368743140, 9858201606189777117);
    xlsx_warehouse_inventory: "xlsx/warehouse_inventory.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => P(628, 11598180790689706787, 1, 17826456935526334265, 1, 5740721986382140944, 3826658818288749961), P(628, 11598180790689706787, 1, 17826456935526334265, 0, 6601085983368743140, 3826658818288749961);
    xlsx_stanley_cups: "xlsx/stanley_cups.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => P(219, 4202824252400165945, 2, 5825138797493373508, 2, 11418230896821825537, 9203295897844314020), P(219, 4202824252400165945, 2, 5825138797493373508, 0, 6601085983368743140, 9203295897844314020);
    xlsx_test_01: "xlsx/test_01.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => P(540, 11338877590710940882, 3, 16410540182127846755, 3, 17245224457473688004, 13330380069160178406), P(540, 11338877590710940882, 3, 16410540182127846755, 0, 6601085983368743140, 13330380069160178406);
    xlsx_tiny: "xlsx/excel_tiny_excel.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => P(102, 9590823218354962587, 2, 12771474488264541112, 2, 5634663921554050465, 17810363697186030722), P(102, 9590823218354962587, 2, 12771474488264541112, 0, 6601085983368743140, 17810363697186030722);
    xlsb_test: "xlsx/test_xlsb.xlsb", "application/vnd.ms-excel.sheet.binary.macroEnabled.12" => P(212, 758908636350202715, 1, 16719153563019261730, 3, 4224387558365806524, 11068174651711184564), P(212, 758908636350202715, 1, 16719153563019261730, 0, 6601085983368743140, 11068174651711184564);
    xls_test_excel: "xls/test_excel.xls", "application/vnd.ms-excel" => P(613, 6799737933152797769, 1, 16803812662135394162, 1, 4111529117005616903, 2313485541320609254), P(613, 6799737933152797769, 1, 16803812662135394162, 0, 6601085983368743140, 2313485541320609254);
    xls_tests_example: "xls/tests_example.xls", "application/vnd.ms-excel" => P(1300, 15066167082570905885, 3, 12549721765794612338, 3, 9132953353465480540, 9563273896128203036), P(1300, 15066167082570905885, 3, 12549721765794612338, 0, 6601085983368743140, 9563273896128203036);
    docx_tables: "docx/docx_tables.docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => P(155, 4691075554946387561, 3, 15552393925904814931, 1, 15851001692384435201, 14761042868418150119), P(155, 4691075554946387561, 3, 15552393925904814931, 0, 6601085983368743140, 14761042868418150119);
    docx_word_tables: "docx/word_tables.docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => P(895, 417061002454932266, 5, 15026829662851164671, 1, 4892218062115147676, 16755719834853931460), P(895, 417061002454932266, 5, 15026829662851164671, 0, 6601085983368743140, 16755719834853931460);
    docx_quarterly_report: "docx/quarterly_operations_report.docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => P(1205, 5385931203184825159, 1, 5946509890334701119, 1, 8730117598893075739, 5435911388779751855), P(1205, 5385931203184825159, 1, 5946509890334701119, 0, 6601085983368743140, 5435911388779751855);
    pptx_pitch_deck: "pptx/pitch_deck_presentation.pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation" => P(5111, 7581555640654103766, 1, 4951423503888434476, 19, 5422605745437853054, 11907837587595864191), P(5111, 7581555640654103766, 1, 4951423503888434476, 0, 6601085983368743140, 11907837587595864191);
    pptx_sample: "pptx/powerpoint_sample.pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation" => P(487, 5036140831330109596, 1, 17776290263238758424, 3, 18752363949610391, 13881444763829386017), P(487, 5036140831330109596, 1, 17776290263238758424, 0, 6601085983368743140, 13881444763829386017);
    odp_with_table: "odp/with_table.odp", "application/vnd.oasis.opendocument.presentation" => P(5, 12322302298318966085, 1, 13307964619119764894, 0, 6601085983368743140, 17499562725476306448), P(5, 12322302298318966085, 1, 13307964619119764894, 0, 6601085983368743140, 17499562725476306448);
}
