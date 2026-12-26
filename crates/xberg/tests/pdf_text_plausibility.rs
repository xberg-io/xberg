//! Language/dictionary-plausibility detection (issue #1696) against the real corpus.
//!
//! Every config leaves `ocr` unset, so these check the `implausible_text_pages` metadata
//! field on its own, without an OCR backend registered to act on it. Fixtures are read
//! directly from `test_documents/`, which is bucket-fetched and not committed (see the
//! `test-corpus` skill); a test whose fixture is not present prints a greppable `SKIP:` line
//! and returns, unless `XBERG_REQUIRE_TEST_FIXTURES=1`.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]

mod helpers;

use std::path::{Path, PathBuf};

use xberg::core::config::{ExtractInput, ExtractionConfig};
use xberg::types::FormatMetadata;

fn corpus(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../test_documents")
        .join(relative)
}

/// Extract a corpus PDF and return `(page_count, implausible_text_pages)`, or `None` when the
/// fixture is not materialized locally.
async fn plausibility_metadata(relative: &str, config: &ExtractionConfig) -> Option<(usize, Option<Vec<u32>>)> {
    if helpers::skip_if_missing(relative) {
        return None;
    }
    let path = corpus(relative);

    let input = ExtractInput::from_uri(path.to_string_lossy().into_owned());
    let result = xberg::extract(input, config)
        .await
        .unwrap_or_else(|error| panic!("extraction failed for {relative}: {error}"));

    assert!(result.errors.is_empty(), "{relative}: {:?}", result.errors);
    let document = result
        .results
        .first()
        .unwrap_or_else(|| panic!("{relative}: no result"));

    let page_count = document.counts.pages;
    let implausible = match &document.metadata.format {
        Some(FormatMetadata::Pdf(pdf)) => pdf.implausible_text_pages.clone(),
        other => panic!("expected PDF metadata for {relative}, got {other:?}"),
    };
    Some((page_count, implausible))
}

const PROSE: [&str; 12] = [
    "The harbour office keeps a written record of every vessel that enters the bay,",
    "together with the name of its master and the port from which it last sailed.",
    "When a storm is expected the keeper of the light sends a messenger to the town,",
    "and the fishing boats are drawn up on the beach before the wind begins to rise.",
    "In the morning the clerks compare the record with the list that the pilots hold,",
    "because a ship that is missing from one of them may be in need of assistance.",
    "Most of the traffic consists of small coasting vessels that carry timber and salt,",
    "but in the summer months larger ships arrive with grain from the southern ports.",
    "The council has asked for a second jetty so that both kinds can unload together,",
    "and the engineers have promised to deliver their drawings before the end of the year.",
    "Until then the harbour master decides each day which of the ships may come alongside,",
    "and the others wait at anchor behind the island until there is room for them.",
];

fn rot3(character: char) -> char {
    match character {
        'a'..='z' => char::from((character as u8 - b'a' + 3) % 26 + b'a'),
        'A'..='Z' => char::from((character as u8 - b'A' + 3) % 26 + b'A'),
        other => other,
    }
}

/// Two pages of drawn English prose whose `/ToUnicode` CMap gives `decode(letter)` for each letter.
fn prose_pdf(decode: fn(char) -> char) -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};
    use std::fmt::Write as _;

    let mut map = String::from(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /Test def /CMapType 2 def\n\
         1 begincodespacerange <00> <FF> endcodespacerange\n95 beginbfchar\n",
    );
    for code in 0x20_u8..=0x7e {
        writeln!(map, "<{code:02X}> <{:04X}>", u32::from(decode(char::from(code)))).unwrap();
    }
    map.push_str("endbfchar endcmap CMapName currentdict /CMap defineresource pop end end\n");

    let mut pdf = Document::with_version("1.4");
    let pages = pdf.new_object_id();
    let to_unicode = pdf.add_object(Stream::new(dictionary! {}, map.into_bytes()));
    let font = pdf.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding", "ToUnicode" => to_unicode,
    });
    let mut operators = String::new();
    for (line, text) in PROSE.iter().enumerate() {
        writeln!(operators, "BT /F1 11 Tf 72 {} Td ({text}) Tj ET", 720 - 15 * line).unwrap();
    }
    let kids: Vec<Object> = (0..2)
        .map(|_| {
            let content = pdf.add_object(Stream::new(dictionary! {}, operators.clone().into_bytes()));
            pdf.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages, "Contents" => content,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
            })
            .into()
        })
        .collect();
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 2 }),
    );
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("write the synthetic PDF");
    bytes
}

async fn implausible_pages(pdf: Vec<u8>) -> Option<Vec<u32>> {
    let input = ExtractInput::from_bytes(pdf, "application/pdf", None);
    let result = xberg::extract(input, &ExtractionConfig::default())
        .await
        .expect("extract the synthetic PDF");
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.results[0].counts.pages, 2);
    match &result.results[0].metadata.format {
        Some(FormatMetadata::Pdf(pdf)) => pdf.implausible_text_pages.clone(),
        other => panic!("expected PDF metadata, got {other:?}"),
    }
}

/// A `/ToUnicode` CMap that maps every letter to a wrong one gives clean text that is no language, so
/// each page is flagged. The same pages with a correct CMap are not.
#[tokio::test]
async fn pages_with_a_wrong_character_map_are_flagged() {
    assert_eq!(implausible_pages(prose_pdf(rot3)).await, Some(vec![1, 2]));
    assert_eq!(implausible_pages(prose_pdf(|letter| letter)).await, Some(vec![]));
}

/// A genuine, correctly-mapped born-digital prose document: no page should read as
/// implausible.
#[tokio::test]
async fn born_digital_prose_fixture_has_no_implausible_pages() {
    let Some((_, implausible)) = plausibility_metadata("pdf/187095617.pdf", &ExtractionConfig::default()).await else {
        return;
    };

    assert_eq!(
        implausible.as_deref(),
        Some(&[][..]),
        "a correctly-mapped born-digital prose document must not be flagged implausible"
    );
}

/// A FinTabNet table page: mostly numeric/tabular content, correctly mapped. The detector
/// must abstain on non-prose content rather than guess, so no page should be flagged.
#[tokio::test]
async fn fintabnet_table_fixture_has_no_implausible_pages() {
    let Some((_, implausible)) =
        plausibility_metadata("pdf/ft_BKNG_2012_page_109_t0.pdf", &ExtractionConfig::default()).await
    else {
        return;
    };

    assert_eq!(
        implausible.as_deref(),
        Some(&[][..]),
        "a correctly-mapped table page must not be flagged implausible"
    );
}
