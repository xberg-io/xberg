//! GH#3927 — in a ruled table whose right cells are 8pt bullet lists, an item starting with the
//! two-letter word `AU` came out with `AU` interleaved letter by letter into the next word
//! (`LAlzUzhxóü`), and the items were written again as a list after the table.
//!
//! The fixture is the reporter's page with every letter replaced by another of the same font;
//! layout, fonts and operators are unchanged. Each bullet is drawn in its own text object
//! before the item text, so the merged span holds a space the glyph stream does not.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OutputFormat};

const ITEMS: [&str; 4] = [
    "AU Llzzhxóü Fhbwä",
    "AU Lzhsxßz Gbólxówxly Ücócüzh",
    "AU Ääzhclxbój Ücócüzh",
    "Ücqbh Aóßxdzól Uzce",
];
const INTERLEAVED: [&str; 4] = ["LAlzUzhxóü", "LAzhUsxßz", "ÄAäUzhclxbój", "AÜócßqxbdhzól"];

fn extract_markdown() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/pdf/regressions/table_cell/gh3927-table-cell-bullet.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {path:?}: {e}"));
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    extract_bytes_document_blocking(&bytes, "application/pdf", &config)
        .unwrap_or_else(|e| panic!("extract fixture {path:?}: {e}"))
        .content
}

#[test]
fn bullet_items_keep_their_words_and_appear_once() {
    let content = extract_markdown();
    for word in INTERLEAVED {
        assert!(!content.contains(word), "{word:?} is interleaved in {content:?}");
    }
    for item in ITEMS {
        let bullet = format!("• {item}");
        assert_eq!(content.matches(&bullet).count(), 1, "{bullet:?} once in {content:?}");
        assert!(
            !content.contains(&format!("- {item}")),
            "{item:?} is repeated as a list item after its table: {content:?}"
        );
    }
}
