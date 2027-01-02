use xberg::{ExtractionConfig, types::ExtractionMethod};

const JUNK_SCAN: &[u8] = include_bytes!("../fixtures/ocr/hidden_layer_ccitt_2694/four-page-junk-layer.pdf");
// Tesseract 5.5.5 reads the page footer as "Vol.2A" and one fewer "end-level" pair than 5.5.4. ~keep
const FORCED_SDM_WORDS: usize = 581;
const KHMER: &[u8] = include_bytes!("../fixtures/pdf/khmer-cluster-2536/genuinely-partial-mapped.pdf");

async fn read(bytes: &[u8], config: &ExtractionConfig) -> xberg::ExtractedDocument {
    super::helpers::extract_bytes_document(bytes, "application/pdf", config)
        .await
        .unwrap()
}

fn native_config(config: &ExtractionConfig) -> ExtractionConfig {
    let mut native = config.clone();
    native.ocr_mode = xberg::OcrMode::Disabled;
    native
}

fn forced_config(config: &ExtractionConfig) -> ExtractionConfig {
    let mut forced = config.clone();
    forced.ocr_mode = xberg::OcrMode::Force;
    forced
}

fn fragmented_junk_layer() -> Vec<u8> {
    let mut document = lopdf::Document::load_mem(JUNK_SCAN).unwrap();
    let mut replacements = 0;
    for id in document.get_pages().into_values() {
        let bytes = document.get_page_content(id);
        assert!(!bytes.is_empty(), "every source page has a content stream");
        let mut content = lopdf::content::Content::decode(&bytes).unwrap();
        for operation in &mut content.operations {
            if operation.operator == "Tj" {
                operation.operands = vec![lopdf::Object::string_literal("x x x x x x x x")];
                replacements += 1;
            }
        }
        let stream = document.add_object(lopdf::Stream::new(lopdf::Dictionary::new(), content.encode().unwrap()));
        document.get_dictionary_mut(id).unwrap().set("Contents", stream);
    }
    assert_eq!(replacements, 12, "three hidden rows on each of four pages");
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[tokio::test]
async fn automatic_all_pages_replaces_a_disjoint_invisible_junk_layer() {
    let models = tempfile::tempdir().unwrap();
    let config = super::pinned_config(models.path());
    let bytes = fragmented_junk_layer();
    let native = read(&bytes, &native_config(&config)).await;
    assert_eq!(native.content.split_whitespace().collect::<Vec<_>>(), vec!["x"; 96]);
    let forced = read(&bytes, &forced_config(&config)).await;
    for word in ["lighthouse", "Volunteers", "Fishing", "evening"] {
        assert!(
            forced.content.contains(word),
            "the forced control reads {word}: {:?}",
            forced.processing_warnings
        );
    }
    let automatic = read(&bytes, &config).await;
    assert_eq!(automatic.pages.len(), 4);
    assert!(
        automatic.metadata.ocr_used,
        "automatic method {:?}, words {}, warnings {:?}",
        automatic.extraction_method,
        automatic.content.split_whitespace().count(),
        automatic.processing_warnings
    );
    assert!(!automatic.content.split_whitespace().any(|word| word == "x"));
    for word in ["lighthouse", "Volunteers", "Fishing", "evening"] {
        assert!(automatic.content.contains(word), "{word}");
    }
    assert_eq!(
        automatic.content.split_whitespace().collect::<Vec<_>>(),
        forced.content.split_whitespace().collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn unreadable_native_script_control_keeps_the_preexisting_native_route() {
    let models = tempfile::tempdir().unwrap();
    let config = super::pinned_config(models.path());
    let native = read(KHMER, &native_config(&config)).await;
    let count = native
        .content
        .chars()
        .filter(|c| ('\u{1780}'..='\u{17ff}').contains(c))
        .count();
    assert_eq!(count, 28, "the partial native map preserves 28 Khmer characters");
    let automatic = read(KHMER, &config).await;
    assert_eq!(automatic.content, native.content);
    assert_eq!(automatic.extraction_method, Some(ExtractionMethod::Native));
}

fn token_digest(text: &str) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(
        text.split_whitespace().collect::<Vec<_>>().join(" "),
    ))
}

fn token_surplus<'a>(text: &'a str, reference: &str) -> std::collections::BTreeMap<&'a str, usize> {
    let mut counts = std::collections::BTreeMap::new();
    for word in text.split_whitespace() {
        *counts.entry(word).or_insert(0_usize) += 1;
    }
    for word in reference.split_whitespace() {
        if let Some(count) = counts.get_mut(word) {
            *count = count.saturating_sub(1);
        }
    }
    counts.retain(|_, count| *count > 0);
    counts
}

fn expected_forced_surplus() -> std::collections::BTreeMap<&'static str, usize> {
    std::collections::BTreeMap::from([
        ("|", 32),
        ("OOH", 1),
        ("O5H", 1),
        ("OGH", 1),
        ("OAH", 1),
        ("OBH", 1),
        ("OCH", 1),
        ("ODH", 1),
        ("OEH", 1),
        ("end-level", 1),
        ("Vol.2A", 1),
        ("OFH,", 1),
        ("O6H);", 1),
        ("4€H", 1),
        ("GMByte,", 1),
    ])
}

fn expected_native_surplus() -> std::collections::BTreeMap<&'static str, usize> {
    std::collections::BTreeMap::from([
        ("00H", 1),
        ("05H", 1),
        ("06H", 1),
        ("0AH", 1),
        ("0BH", 1),
        ("0CH", 1),
        ("0DH", 1),
        ("0EH", 1),
        ("2nd-level", 1),
        ("2A", 1),
        ("0FH,", 1),
        ("06H);", 1),
        ("4EH", 1),
        ("6MByte,", 1),
        ("Vol.", 1),
    ])
}

/// The native read of SDM p815 in row order: plain text takes the structured path's span order
/// since 0bfe9981c2, which reads Table 3-12 row by row instead of column by column. ~keep
const NATIVE_SDM_DIGEST: &str = "f7c4efea7a76d637c7a84cdac3b13f67cd2c9a671f57b273fc7a24fd46fc6504";

fn assert_sdm_word_difference(native: &str, forced: &str) {
    assert_eq!(token_surplus(forced, native), expected_forced_surplus());
    assert_eq!(token_surplus(native, forced), expected_native_surplus());
    assert_eq!(token_digest(native), NATIVE_SDM_DIGEST);
    // The forced read puts the page header first and keeps the 00H row in one piece around the caption. ~keep
    assert_eq!(
        token_digest(forced),
        "9661768c57cf332cd254aeb8505e41c307b70400932a91ee1710ef8d0b7cb907"
    );
}

#[tokio::test]
async fn forced_ocr_at_the_all_pages_seam_returns_the_full_recognized_text() {
    let models = tempfile::tempdir().unwrap();
    let config = super::plain_config(models.path());
    let bytes = super::excerpt(&[super::SOURCE_PAGE]);
    let automatic = read(&bytes, &config).await;
    let forced = read(&bytes, &forced_config(&config)).await;
    let native = read(&bytes, &native_config(&config)).await;
    assert!(
        automatic
            .content
            .split_whitespace()
            .eq(native.content.split_whitespace())
    );
    assert_eq!(automatic.content.split_whitespace().count(), super::SOURCE_WORDS);
    assert_eq!(forced.extraction_method, Some(ExtractionMethod::Ocr));
    assert_eq!(
        forced.content.split_whitespace().count(),
        FORCED_SDM_WORDS,
        "the pinned full-page OCR read"
    );
    assert!(
        forced
            .content
            .contains("Table 3-12. Encoding of CPUID Leaf 2 Descriptors")
    );
    assert!(forced.content.trim_end().ends_with("Vol.2A 3-241"));
    assert_sdm_word_difference(&native.content, &forced.content);
}

#[tokio::test]
async fn explicit_tesseract_options_keep_the_original_native_table_once() {
    let models = tempfile::tempdir().unwrap();
    let mut config = super::plain_config(models.path());
    config.ocr.as_mut().unwrap().tesseract_config = Some(xberg::TesseractConfig::default());
    config.ocr.as_mut().unwrap().backend_options = Some(serde_json::json!({ "use_cache": false }));
    let bytes = super::excerpt(&[super::SOURCE_PAGE]);
    let native = read(&bytes, &native_config(&config)).await;
    let automatic = read(&bytes, &config).await;
    let count = automatic.content.split_whitespace().count();
    assert_eq!(count, super::SOURCE_WORDS);
    assert!(
        automatic
            .content
            .split_whitespace()
            .eq(native.content.split_whitespace())
    );
    assert_eq!(token_digest(&automatic.content), NATIVE_SDM_DIGEST);
}

#[tokio::test]
async fn naca_2425_all_pages_replaces_the_junk_layer_with_the_confident_read() {
    const PAGE: &str = "pdf/regression_pages/nasa-naca-report-1135-p25.pdf";
    let bytes = std::fs::read(super::helpers::get_test_file_path(PAGE)).unwrap();
    use sha2::Digest;
    assert_eq!(
        hex::encode(sha2::Sha256::digest(&bytes)),
        "1696465613177c9059fea2edd8a109c753c649fdfb80cf33712d9d890f0a3ed0"
    );
    let models = tempfile::tempdir().unwrap();
    let config = super::plain_config(models.path());
    let native = read(&bytes, &native_config(&config)).await;
    // The rebuild of a scan's text layer writes a space between its strings (#4803) and between table
    // entries of neighbouring rows that cover each other (#6187), and no decimal point is added where
    // the layer draws none. ~keep
    assert_eq!(native.content.split_whitespace().count(), 1985);
    assert!(native.content.contains("COMMI2\"rEE"));
    let forced = read(&bytes, &forced_config(&config)).await;
    assert!(forced.content.split_whitespace().count() > 2000);
    let automatic = read(&bytes, &config).await;
    assert!(automatic.metadata.ocr_used);
    assert!(!automatic.content.contains("COMMI2\"rEE"));
    assert!(automatic.content.split_whitespace().any(|word| word == "COMMITTEE"));
    // Automatic keeps a second reading that differs from the table (`51. 000 090`), which the forced
    // Plain page leaves out. So it prints every forced word, and no word that only the junk layer
    // holds. ~keep
    let runs = |text: &str| {
        let mut counts = std::collections::BTreeMap::<String, usize>::new();
        for run in text.split(|c: char| !c.is_alphanumeric()).filter(|run| !run.is_empty()) {
            *counts.entry(run.to_owned()).or_default() += 1;
        }
        counts
    };
    let (printed, wanted) = (runs(&automatic.content), runs(&forced.content));
    let missing: Vec<_> = wanted.keys().filter(|run| !printed.contains_key(*run)).collect();
    assert!(missing.is_empty(), "{missing:?}");
    // The standalone OCR value has a different context from the decimal in the hidden layer.
    // Count the ordered whitespace tokens so splitting punctuation cannot satisfy this witness. ~keep
    let ocr_value_row_count = |text: &str| {
        text.split_whitespace()
            .collect::<Vec<_>>()
            .windows(3)
            .filter(|window| *window == ["5194", "84", "15.10"])
            .count()
    };
    assert!(native.content.split_whitespace().any(|word| word == "3.84"));
    assert_eq!(ocr_value_row_count(&forced.content), 1);
    assert_eq!(ocr_value_row_count(&automatic.content), 1);
    let markdown = read(
        &bytes,
        &ExtractionConfig {
            output_format: xberg::OutputFormat::Markdown,
            ..forced_config(&config)
        },
    )
    .await;
    let read_runs = runs(&markdown.content);
    let layer = runs(&native.content);
    let foreign: Vec<_> = printed
        .keys()
        .filter(|run| layer.contains_key(*run) && !wanted.contains_key(*run) && !read_runs.contains_key(*run))
        .collect();
    assert!(foreign.is_empty(), "{foreign:?}");
    let (printed, wanted) = (printed.values().sum::<usize>(), wanted.values().sum::<usize>());
    assert!(
        printed * 100 <= wanted * 105,
        "{printed} against {wanted}: the page repeats its table"
    );
    assert!(
        automatic.pages[0]
            .ocr_confidence
            .as_ref()
            .unwrap()
            .score
            .is_some_and(|score| score >= 0.75)
    );
}
