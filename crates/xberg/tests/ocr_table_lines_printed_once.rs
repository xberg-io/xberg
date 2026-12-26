//! A table read with OCR is printed once, also when its column titles take two lines (GH#4952).

#![cfg(all(
    feature = "ocr",
    feature = "pdf",
    feature = "quality",
    feature = "bundle-tessdata-eng",
    not(target_arch = "wasm32")
))]

mod helpers;
use helpers::extract_bytes_document_blocking;
use std::collections::BTreeMap;
use xberg::core::config::{ContentFilterConfig, ExtractionConfig, OcrConfig, OutputFormat};

/// A duty list with titles of two lines, and a note at the foot of the page. The font has no map
/// from glyphs to characters, so the page has to be read with OCR. ~keep
const CREW: &[u8] = include_bytes!("fixtures/ocr/two_line_titles_duty_list.pdf");
/// A log of water tests with titles of two lines. ~keep
const POOL: &[u8] = include_bytes!("fixtures/ocr/two_line_titles_water_log.pdf");
/// The duty list with the number of one row again below the table, in 4 points. The text layer holds
/// this number and most rows. ~keep
const NUMBER_BELOW: &[u8] = include_bytes!("fixtures/ocr/number_below_a_table_that_ocr_misses.pdf");
/// A contents page with dot leaders and a right text layer. OCR reads the leaders as noise and puts
/// some of the lines into a table. ~keep
const CONTENTS: &[u8] = include_bytes!("fixtures/ocr/contents_page_with_dot_leaders.pdf");
/// A page with two tables and a right text layer, and a contents page behind it. ~keep
const TABLE_AND_CONTENTS: &[u8] = include_bytes!("fixtures/ocr/table_page_before_contents_page.pdf");

fn word_counts(document: &xberg::ExtractedDocument) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for word in document.content.split(|c: char| c.is_whitespace() || c == '|') {
        if word.chars().any(char::is_alphanumeric) {
            *counts.entry(word.to_string()).or_insert(0) += 1;
        }
    }
    counts
}

fn read(pdf: &[u8], config: &ExtractionConfig) -> xberg::ExtractedDocument {
    extract_bytes_document_blocking(pdf, "application/pdf", config).expect("the page must be read")
}

/// Every format but plain text builds the page a second time from the lines of the read. ~keep
const FORMATS: [OutputFormat; 2] = [OutputFormat::Plain, OutputFormat::Markdown];

fn config(output_format: OutputFormat) -> ExtractionConfig {
    ExtractionConfig {
        output_format,
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    }
}

fn assert_printed_once(pdf: &[u8], words: &[&str]) {
    for format in FORMATS {
        let document = read(pdf, &config(format.clone()));
        let counts = word_counts(&document);
        assert_eq!(document.tables.len(), 1, "{format:?}: {}", document.content);
        for word in words {
            assert_eq!(counts.get(*word), Some(&1), "{format:?} {word}: {}", document.content);
        }
    }
}

#[test]
fn a_duty_list_with_titles_of_two_lines_is_printed_once() {
    assert_printed_once(
        CREW,
        &["Family", "name", "Bridge", "Lindqvist", "Granite", "Osprey", "door"],
    );
}

#[test]
fn a_water_log_with_titles_of_two_lines_is_printed_once() {
    let words = [
        "Station",
        "Tester",
        "Morning",
        "Harbour",
        "Lindqvist",
        "Observatory",
        "Moreau",
    ];
    assert_printed_once(POOL, &words);
}

/// The element output is made from a copy of the page that is taken before the text is written. The
/// lines that the table prints must be gone from that copy too. ~keep
#[test]
fn the_element_output_prints_the_table_once() {
    let by_element = ExtractionConfig {
        result_format: xberg::types::ResultFormat::ElementBased,
        ..config(OutputFormat::Plain)
    };
    let elements = read(CREW, &by_element).elements.expect("the elements must be there");
    let texts: Vec<&str> = elements.iter().map(|element| element.text.as_str()).collect();
    for name in ["Lindqvist", "Granite", "Osprey"] {
        let times: usize = texts.iter().map(|text| text.matches(name).count()).sum();
        assert_eq!(times, 1, "{name}: {texts:#?}");
    }
}

/// A caller that asks the PDF extractor itself gets a result that no pipeline step has seen. ~keep
#[test]
fn the_extractor_alone_prints_the_table_once() {
    use xberg::plugins::DocumentExtractor;
    let runtime = tokio::runtime::Runtime::new().expect("the runtime must start");
    for format in FORMATS {
        let input = xberg::ExtractInput::from_bytes(CREW.to_vec(), "application/pdf", None);
        let config = config(format.clone());
        let document = runtime
            .block_on(xberg::extractors::pdf::PdfExtractor.extract(input, &config))
            .expect("the page must be read");
        let counts = word_counts(&document);
        assert_eq!(document.tables.len(), 1, "{format:?}: {}", document.content);
        for name in ["Lindqvist", "Granite", "Osprey"] {
            assert_eq!(counts.get(name), Some(&1), "{format:?} {name}: {}", document.content);
        }
    }
}

/// The number below the table is too small for OCR, so it comes from the text layer. A row of the
/// table has the same number.
///
/// One step adds words of the text layer that OCR missed to the read. Markdown always runs it, and
/// plain text only in a build with PaddleOCR (see `ocr_layer_tokens_2952.rs`). Without it, plain text
/// prints the number once, also at a commit without the check of the table lines. ~keep
#[test]
fn a_number_below_the_table_that_only_the_text_layer_has_stays() {
    for format in FORMATS {
        let document = read(NUMBER_BELOW, &config(format.clone()));
        let counts = word_counts(&document);
        let adds_layer_words = cfg!(any(feature = "paddle-ocr-ort", feature = "paddle-ocr-tract"));
        if adds_layer_words || format != OutputFormat::Plain {
            assert_eq!(counts.get("33.2"), Some(&2), "{format:?}: {}", document.content);
        }
        assert_eq!(counts.get("Fontaine"), Some(&1), "{format:?}: {}", document.content);
    }
}

/// The page prints the lines of the text layer above the OCR text, without the words that both have.
/// That step must count the words before a repeated line leaves the OCR text. If it counts them later,
/// this line loses its page number. Markdown joins the lines, so the check looks at the words in order. ~keep
#[test]
fn a_contents_line_of_the_text_layer_keeps_its_page_number() {
    for format in FORMATS {
        let document = read(CONTENTS, &config(format.clone()));
        let text = document.content.replace('\\', "");
        let words: Vec<&str> = text.split_whitespace().filter(|word| *word != ".").collect();
        let whole = words.join(" ").matches("23.3.11.1 Scaling Tank Buoy 23-34").count();
        assert_eq!(whole, 1, "{format:?}: {}", document.content);
    }
}

/// One check for all pages of the document decides whether each OCR row stands on its own line. It
/// compares the letters of two forms of the text. If the lines that a table prints are gone from only
/// one of the two, the contents page changes the answer, and the rows of page 1 run into one line. ~keep
#[test]
fn the_rows_of_a_page_stay_on_their_own_lines_before_a_contents_page() {
    let with_headers = ExtractionConfig {
        content_filter: Some(ContentFilterConfig {
            include_headers: true,
            include_footers: true,
            ..Default::default()
        }),
        ..config(OutputFormat::Plain)
    };
    let document = read(TABLE_AND_CONTENTS, &with_headers);
    for row in [
        "WINCHSS rmm3, m32 m32 to rmm3 register.",
        "G NA ModRM:reg (r, w) ModRM:r/m (r) NA",
    ] {
        let own_line = document.content.lines().any(|line| line.trim() == row);
        assert!(own_line, "{row}: {}", document.content);
    }
}
