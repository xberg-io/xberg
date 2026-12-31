use lopdf::{Document, Object, dictionary};
use xberg::{ExtractedDocument, ExtractionConfig};

pub(super) fn resources(document: &Document, page: &lopdf::Dictionary) -> lopdf::Dictionary {
    match page.get(b"Resources").unwrap() {
        Object::Reference(id) => document.get_dictionary(*id).unwrap().clone(),
        Object::Dictionary(value) => value.clone(),
        value => panic!("unexpected page resources: {value:?}"),
    }
}

pub(super) fn stamped_table_pages() -> Vec<u8> {
    let source = include_bytes!("../fixtures/ocr/shaded_table_scan.pdf");
    let mut document = Document::load_mem(source).unwrap();
    let page_id = *document.get_pages().values().next().unwrap();
    let mut page = document.get_dictionary(page_id).unwrap().clone();
    let root = page.get(b"Parent").unwrap().as_reference().unwrap();
    let font = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let mut page_resources = resources(&document, &page);
    page_resources.set("Font", dictionary! {"ReviewFont" => font});
    page.set("Resources", page_resources);
    let second = document.add_object(page.clone());
    document.objects.insert(page_id, Object::Dictionary(page));
    for id in [page_id, second] {
        document
            .add_page_contents(id, b"BT /ReviewFont 10 Tf 3 Tr 40 40 Td (REVIEW COPY) Tj ET".to_vec())
            .unwrap();
    }
    let tree = document.get_dictionary_mut(root).unwrap();
    tree.set("Kids", vec![Object::Reference(page_id), Object::Reference(second)]);
    tree.set("Count", 2);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

/// The words of a page without the syntax its output format adds: numeric and XML character references,
/// backslash escapes and, for every format, typographic quotes, which structured output writes in ASCII.
fn unescaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        let c = match c {
            '&' => match rest.split_once(';').and_then(|(name, tail)| {
                let decoded = match name {
                    "amp" => '&',
                    "lt" => '<',
                    "gt" => '>',
                    "quot" => '"',
                    _ => char::from_u32(name.strip_prefix('#')?.parse().ok()?)?,
                };
                Some((decoded, tail))
            }) {
                Some((decoded, tail)) => {
                    rest = tail;
                    decoded
                }
                None => c,
            },
            '\\' => match rest.chars().next().filter(char::is_ascii_punctuation) {
                Some(escaped) => {
                    rest = &rest[1..];
                    escaped
                }
                None => c,
            },
            _ => c,
        };
        out.push(match c {
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            _ => c,
        });
    }
    out
}

#[test]
fn unescaped_reads_the_words_of_every_output_format() {
    assert_eq!(
        unescaped("&#95;6, \\_6, &amp; &#39;90 '90 \u{2018}90 R&D a\\b"),
        "_6, _6, & '90 '90 '90 R&D a\\b"
    );
}

async fn read(bytes: &[u8], config: &ExtractionConfig) -> ExtractedDocument {
    super::helpers::extract_bytes_document(bytes, "application/pdf", config)
        .await
        .expect("extract stamped table pages")
}

fn assert_same_tables(actual: &ExtractedDocument, forced: &ExtractedDocument) {
    assert_eq!(actual.tables.len(), 2, "all accepted OCR tables survive");
    let actual_pages = &actual.pages;
    let forced_pages = &forced.pages;
    assert_eq!(actual_pages.len(), 2);
    for (actual_page, forced_page) in actual_pages.iter().zip(forced_pages) {
        assert_eq!(actual_page.page_number, forced_page.page_number);
        assert_eq!(actual_page.tables.len(), 1, "the OCR table belongs to its page");
        assert_eq!(forced_page.tables.len(), 1, "the control has one table per page");
        assert_eq!(
            serde_json::to_value(actual_page.tables[0].as_ref()).unwrap(),
            serde_json::to_value(forced_page.tables[0].as_ref()).unwrap()
        );
    }
    assert_eq!(
        serde_json::to_value(&actual.tables).unwrap(),
        serde_json::to_value(&forced.tables).unwrap()
    );
}

fn assert_same_page_payload(actual: &ExtractedDocument, forced: &ExtractedDocument) {
    assert_same_tables(actual, forced);
    for (page, reference) in actual.pages.iter().zip(&forced.pages) {
        assert_eq!(page.content, reference.content, "per-page OCR text survives");
    }
}

async fn whole_document_control(bytes: &[u8], config: &ExtractionConfig) -> ExtractedDocument {
    let forced = read(
        bytes,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Force,
            ..config.clone()
        },
    )
    .await;
    assert_eq!(forced.tables.len(), 2, "the control recognizes both tables");
    forced
}

fn assert_rejects_changed_table_text(page: &xberg::types::PageContent, reference: &xberg::types::PageContent) {
    let row = page.content.lines().find(|line| line.contains("48,210")).unwrap();
    let mut extra = page.clone();
    extra.content = extra.content.replacen(row, &format!("{row} EXTRA-CELL"), 1);
    assert_ne!(extra.content, page.content);
    assert!(
        !super::plain_contract::scanned_table_body_is_complete(&extra, reference),
        "extra cells must fail despite intact table metadata"
    );
    let mut missing = page.clone();
    missing.content = missing.content.replacen("48,210", "", 1);
    assert_ne!(missing.content, page.content);
    assert!(
        !super::plain_contract::scanned_table_body_is_complete(&missing, reference),
        "missing recognized numeric text must fail despite intact table metadata"
    );
}

#[tokio::test]
async fn automatic_all_pages_keeps_the_ocr_tables_and_page_texts() {
    let models = tempfile::tempdir().unwrap();
    let automatic = super::plain_config(models.path());
    let bytes = stamped_table_pages();
    let native = read(
        &bytes,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Disabled,
            ..automatic.clone()
        },
    )
    .await;
    assert_eq!(native.pages.len(), 2);
    assert!(native.pages.iter().all(|page| page.content.contains("REVIEW COPY")));
    let forced = whole_document_control(&bytes, &automatic).await;
    let actual = read(&bytes, &automatic).await;
    assert_eq!(actual.extraction_method, Some(xberg::types::ExtractionMethod::Mixed));
    assert_same_tables(&actual, &forced);
    super::plain_contract::assert_page_ranges(&actual);
    super::plain_contract::assert_page_ranges(&forced);
    for (page, reference) in actual.pages.iter().zip(&forced.pages) {
        super::plain_contract::assert_scanned_table_body(page, reference);
        assert_rejects_changed_table_text(page, reference);
    }
}

#[tokio::test]
async fn requested_document_structure_and_semantic_elements_keep_the_whole_document_payload() {
    let models = tempfile::tempdir().unwrap();
    let mut automatic = super::pinned_config(models.path());
    automatic.include_document_structure = true;
    automatic.result_format = xberg::types::ResultFormat::ElementBased;
    let bytes = stamped_table_pages();
    let forced = whole_document_control(&bytes, &automatic).await;
    assert!(!forced.document.as_ref().unwrap().nodes.is_empty());
    assert!(!forced.elements.as_slice().is_empty());
    let actual = read(&bytes, &automatic).await;
    assert_same_page_payload(&actual, &forced);
    assert_eq!(
        serde_json::to_value(&actual.document).unwrap(),
        serde_json::to_value(&forced.document).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&actual.elements).unwrap(),
        serde_json::to_value(&forced.elements).unwrap()
    );
    assert_eq!(actual.extraction_method, Some(xberg::types::ExtractionMethod::Ocr));
}

#[tokio::test]
async fn requested_ocr_elements_keep_the_whole_document_payload() {
    let models = tempfile::tempdir().unwrap();
    let mut automatic = super::pinned_config(models.path());
    automatic.ocr.as_mut().unwrap().element_config = Some(xberg::types::OcrElementConfig {
        include_elements: true,
        ..Default::default()
    });
    let bytes = stamped_table_pages();
    let forced = whole_document_control(&bytes, &automatic).await;
    let actual = read(&bytes, &automatic).await;
    assert_eq!(actual.extraction_method, Some(xberg::types::ExtractionMethod::Ocr));
    assert!(!forced.ocr_elements.is_empty());
    assert_eq!(
        serde_json::to_value(&actual.ocr_elements).unwrap(),
        serde_json::to_value(&forced.ocr_elements).unwrap()
    );
    assert_same_page_payload(&actual, &forced);
}

fn table_difference_receipt(format: &xberg::OutputFormat, actual: &ExtractedDocument, forced: &ExtractedDocument) {
    use serde_json::Value;
    use sha2::{Digest, Sha256};

    let digest = |value: &Value| hex::encode(Sha256::digest(serde_json::to_vec(value).unwrap()));
    let compare = |scope: &str, index: usize, actual: &xberg::types::Table, forced: &xberg::types::Table| {
        let left = serde_json::to_value(actual).unwrap();
        let right = serde_json::to_value(forced).unwrap();
        let left_fields = left.as_object().unwrap();
        let right_fields = right.as_object().unwrap();
        let differing = left_fields
            .keys()
            .chain(right_fields.keys())
            .filter(|field| left_fields.get(*field) != right_fields.get(*field))
            .collect::<std::collections::BTreeSet<_>>();
        let first = differing.first().map_or("none", |field| field.as_str());
        eprintln!(
            "proof5988 table format={format:?} scope={scope} index={index} equal={} first={} differing_count={} actual_rows={} forced_rows={} actual_id={} forced_id={} actual_grid={} forced_grid={}",
            u8::from(left == right),
            first,
            differing.len(),
            actual.cells.len(),
            forced.cells.len(),
            digest(&left["table_id"]),
            digest(&right["table_id"]),
            digest(&left["cells"]),
            digest(&right["cells"]),
        );
    };
    eprintln!(
        "proof5988 route format={format:?} actual={:?} forced={:?} actual_pages={} forced_pages={} actual_tables={} forced_tables={}",
        actual.extraction_method,
        forced.extraction_method,
        actual.pages.len(),
        forced.pages.len(),
        actual.tables.len(),
        forced.tables.len(),
    );
    for (index, (left, right)) in actual.pages.iter().zip(&forced.pages).enumerate() {
        eprintln!(
            "proof5988 page format={format:?} index={index} actual_tables={} forced_tables={}",
            left.tables.len(),
            right.tables.len()
        );
        for (table_index, (left_table, right_table)) in left.tables.iter().zip(&right.tables).enumerate() {
            if table_index == 0 {
                compare("page", index, left_table.as_ref(), right_table.as_ref());
            }
        }
    }
    for (index, (left, right)) in actual.tables.iter().zip(&forced.tables).enumerate() {
        compare("document", index, left, right);
    }
}

#[tokio::test]
async fn every_output_format_accepts_the_same_pages_as_plain_output() {
    let models = tempfile::tempdir().unwrap();
    let baseline = super::pinned_config(models.path());
    let bytes = stamped_table_pages();
    let plain = read(
        &bytes,
        &ExtractionConfig {
            output_format: xberg::OutputFormat::Plain,
            ..baseline.clone()
        },
    )
    .await;
    let selected = std::env::var("XBERG_PROOF_5988_FORMAT").ok();
    assert!(matches!(selected.as_deref(), None | Some("Markdown" | "Html" | "Djot")));
    for format in [
        xberg::OutputFormat::Markdown,
        xberg::OutputFormat::Html,
        xberg::OutputFormat::Djot,
    ] {
        if selected.as_ref().is_some_and(|name| name != &format!("{format:?}")) {
            continue;
        }
        let config = ExtractionConfig {
            output_format: format.clone(),
            ..baseline.clone()
        };
        let forced = whole_document_control(&bytes, &config).await;
        let actual = read(&bytes, &config).await;
        table_difference_receipt(&format, &actual, &forced);
        assert_eq!(actual.extraction_method, Some(xberg::types::ExtractionMethod::Mixed));
        assert_same_tables(&actual, &forced);
        for (page, plain_page) in actual.pages.iter().zip(&plain.pages) {
            let content = unescaped(&page.content);
            for word in unescaped(&plain_page.content).split_whitespace() {
                assert!(
                    content.contains(word),
                    "{format:?} page {} lost {word:?}: {content}",
                    page.page_number
                );
            }
        }
    }
}
