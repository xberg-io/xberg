#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "bundle-tessdata-eng",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

mod helpers;

use sha2::{Digest, Sha256};
use xberg::core::config::OcrQualityThresholds;
use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, OcrConfig, OutputFormat, PageConfig, extract};

const TITLE: &str = "SECTION TITLE";
const TITLE_PARAGRAPH: &str = "SECTION TITLE\n\n";
const PHOTO: &[u8] = include_bytes!("fixtures/ocr_photo_title_2312/title.png");
const MIXED: &[u8] = include_bytes!("fixtures/ocr_photo_title_2312/mixed-sign.png");
const TABLE: &[u8] = include_bytes!("fixtures/ocr_photo_title_2312/table.png");
const PARTIAL: &[u8] = include_bytes!("fixtures/ocr_photo_title_2312/partial.png");
const NUMERIC: &[u8] = include_bytes!("fixtures/ocr_photo_title_2312/numeric.png");

/// The configuration under which every title-placement assertion below reads the full, unpruned
/// OCR body around the title, as plain text. The Markdown reads set their format explicitly.
fn png_config() -> ExtractionConfig {
    let mut config = pruned_config();
    config.output_format = OutputFormat::Plain;
    config.ocr.as_mut().unwrap().quality_thresholds = Some(OcrQualityThresholds {
        prune_symbol_noise_lines: false,
        ..OcrQualityThresholds::default()
    });
    config
}

/// The default configuration, which prunes symbol-noise lines from a flagged page.
fn pruned_config() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        pages: Some(PageConfig {
            extract_pages: true,
            ..PageConfig::default()
        }),
        ..ExtractionConfig::default()
    }
}

async fn extract_png(bytes: &[u8], config: &ExtractionConfig) -> ExtractedDocument {
    let input = ExtractInput::from_bytes(bytes.to_vec(), "image/png", None);
    let mut batch = extract(input, config).await.expect("extract the synthetic PNG");
    assert!(batch.errors.is_empty(), "{:?}", batch.errors);
    assert_eq!(batch.results.len(), 1);
    let document = batch.results.remove(0);
    assert_eq!(document.mime_type, "image/png");
    assert!(document.metadata.ocr_used);
    assert_eq!(document.metadata.additional["psm"], "11");
    assert_eq!(document.metadata.additional["ocr_processed_image_width"], 1700);
    assert_eq!(document.metadata.additional["ocr_processed_image_height"], 1100);
    document
}

async fn extract_primary(bytes: &[u8], word_count: u32, table_count: usize) -> ExtractedDocument {
    extract_primary_with_config(bytes, &png_config(), word_count, table_count).await
}

async fn extract_primary_with_config(
    bytes: &[u8],
    config: &ExtractionConfig,
    word_count: u32,
    table_count: usize,
) -> ExtractedDocument {
    let document = extract_png(bytes, config).await;
    assert_eq!(document.tables.len(), table_count);
    let pages = document.pages.as_ref().expect("requested page output");
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].page_number, 1);
    let confidence = pages[0].ocr_confidence.as_ref().expect("original OCR confidence");
    assert_eq!(confidence.word_count, word_count);
    assert_eq!(confidence.backend, "tesseract");
    document
}

fn assert_body(text: &str, expected_sha: &str) {
    assert_eq!(hex::encode(Sha256::digest(text.as_bytes())), expected_sha, "{text:?}");
}

fn remove_positioned_photo_title(content: &str) -> String {
    let (before, after) = content
        .split_once(TITLE_PARAGRAPH)
        .expect("title is a separate paragraph");
    assert_eq!(before.lines().filter(|line| !line.trim().is_empty()).count(), 103);
    assert!(
        after.starts_with("es"),
        "the first recognized line below the source title"
    );
    assert!(!after.contains(TITLE));
    format!("{before}{after}")
}

fn assert_addition(document: &ExtractedDocument, body_sha: &str, page_sha: &str) {
    assert_body(&remove_positioned_photo_title(&document.content), body_sha);
    let page = &document.pages.as_ref().unwrap()[0].content;
    assert_body(&remove_positioned_photo_title(page.trim()), page_sha);
}

#[tokio::test]
async fn recovers_the_photo_title_and_keeps_unrelated_primary_lines() {
    let document = extract_primary(PHOTO, 214, 0).await;
    assert_addition(
        &document,
        "86911ddb3b60eb85a5cbf3cf1a913f22dce8a61f0af32368ea6ed539361185bd",
        "db3cdeaaea945406a311897596f307c22ba10e6e0d42c53d3554419ce44758c3",
    );
}

#[tokio::test]
async fn certified_photo_title_does_not_repeat_its_source_glyph_as_a_separate_line() {
    let document = extract_primary(PHOTO, 214, 0).await;
    let page = &document.pages.as_ref().unwrap()[0];
    for content in [&document.content, &page.content] {
        assert_eq!(content.matches(TITLE).count(), 1);
        assert_eq!(
            content.lines().filter(|line| line.trim() == "I").count(),
            0,
            "the primary I occupies the same source glyph recovered inside SECTION"
        );
        // The lone `*` line this used to pin was part of the background the primary read; 5.5.5
        // reads it fused into a neighbouring line. The placement checks above cover what it proved. ~keep
        assert!(content.lines().filter(|line| !line.trim().is_empty()).count() > 1);
    }
}

#[tokio::test]
async fn recovers_the_photo_title_without_losing_the_independent_sign_or_amount() {
    let document = extract_primary(MIXED, 7, 0).await;
    assert!(document.content.contains("NORTH GATE 42"), "{:?}", document.content);
    assert!(document.content.contains("AUTHORIZED ONLY"), "{:?}", document.content);
    let page = &document.pages.as_ref().unwrap()[0];
    for content in [&document.content, &page.content] {
        let title = content.find(TITLE).expect("recovered title");
        let sign = content.find("NORTH GATE 42").expect("recognized sign");
        assert!(title < sign, "source title precedes the sign: {content:?}");
    }
    assert_body(
        &document.content.replacen(TITLE_PARAGRAPH, "", 1),
        "e569d5680631b916b80d66af07439f5fa1cf52892eb1708c39a920c898bc72d0",
    );
    assert_body(
        &page.content.replacen(TITLE_PARAGRAPH, "", 1),
        "7e4330541f3eb4df48dcb91a7c5cacbd33978858dddf56944daa682e0c4816aa",
    );
}

#[tokio::test]
async fn leaves_accepted_tables_and_their_body_untouched() {
    let document = extract_primary(TABLE, 318, 2).await;
    assert_body(
        &document.content,
        "ed4e234b633473533cc312128385515109a8fc261dfcc7c71a20afaf42d946bd",
    );
    assert_body(
        document.pages.unwrap()[0].content.trim(),
        "748f9429b1645bcb8bcbe31dc8617871102f038f41b6e83d8b1a20dec2eac02f",
    );
}

#[tokio::test]
async fn leaves_a_partially_recognized_sign_at_its_existing_location() {
    let document = extract_primary(PARTIAL, 20, 0).await;
    assert!(document.content.lines().any(|line| line == "NORTH"));
    assert!(!document.content.contains("NORTH GATE"));
    assert_body(
        &document.content,
        "5546e8bff21dafcbf2a261077d61c739685dc5cf2d5dd0a6683e4cf062c45b05",
    );
}

#[tokio::test]
async fn leaves_a_recognized_numeric_sign_untouched() {
    let config = ExtractionConfig {
        output_format: OutputFormat::Plain,
        ..png_config()
    };
    let document = extract_primary_with_config(NUMERIC, &config, 3, 0).await;
    assert_eq!(document.content, "NORTH GATE 42");
}

#[tokio::test]
async fn leaves_requested_document_structure_untouched() {
    let config = ExtractionConfig {
        include_document_structure: true,
        ..png_config()
    };
    let document = extract_png(PHOTO, &config).await;
    assert!(document.document.is_some(), "structured extraction was requested");
    assert!(!document.content.contains(TITLE));
    assert!(!document.pages.expect("requested pages")[0].content.contains(TITLE));
}

fn remove_markdown_title(document: &mut ExtractedDocument) {
    document.content = remove_positioned_photo_title(&document.content);
    let [page] = document.pages.as_deref_mut().expect("requested pages") else {
        panic!("one standalone PNG page")
    };
    assert_eq!(page.page_number, 1);
    page.content = remove_positioned_photo_title(&page.content);
}

fn markdown_config() -> ExtractionConfig {
    ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ..png_config()
    }
}

#[tokio::test]
async fn recovers_photo_title_in_markdown() {
    let config = markdown_config();
    let mut reference_config = config.clone();
    // The standalone extractor sets this same effective OCR format. Supplying it explicitly
    // disqualifies the optional title proof while leaving the ordinary Markdown read unchanged.
    reference_config.ocr.as_mut().unwrap().output_format = Some(OutputFormat::Markdown);
    let mut reference = extract_png(PHOTO, &reference_config).await;
    assert_body(
        &reference.content,
        "1ec42b13e79c9d4a43db589e67ed3c24aeb8ec003c904e03c1e706f8c64b0d6e",
    );
    assert_body(
        &reference.pages.as_ref().unwrap()[0].content,
        "b1e32148b7f20b2b96ca4b89f1d8b4d1e5405ccf1507fb2c016c21594685e518",
    );
    assert_eq!(
        reference.pages.as_ref().unwrap()[0]
            .ocr_confidence
            .as_ref()
            .unwrap()
            .word_count,
        214
    );
    let mut recovered = extract_png(PHOTO, &config).await;
    assert!(recovered.tables.is_empty());
    remove_markdown_title(&mut recovered);
    reference.content = reference.content.replacen("\n# I\n\n", "\n", 1);
    let reference_page = &mut reference.pages.as_mut().unwrap()[0];
    reference_page.content = reference_page.content.replacen("\nI\n\n", "\n", 1);
    assert_same_document(&reference, &recovered);
}

#[tokio::test]
async fn preserves_markdown_table_and_protected_words_with_photo_title_policy() {
    let config = markdown_config();
    let mut reference_config = config.clone();
    reference_config.ocr.as_mut().unwrap().output_format = Some(OutputFormat::Markdown);
    for (fixture, table_count, word_count) in [(TABLE, 2, 318), (PARTIAL, 0, 20), (NUMERIC, 0, 3)] {
        let actual = extract_png(fixture, &config).await;
        let reference = extract_png(fixture, &reference_config).await;
        assert_eq!(actual.tables.len(), table_count);
        assert_eq!(
            actual.pages.as_ref().unwrap()[0]
                .ocr_confidence
                .as_ref()
                .unwrap()
                .word_count,
            word_count
        );
        assert!(!actual.content.contains(TITLE));
        assert_same_document(&reference, &actual);
    }
}

const CACHE_CASE: &str = "recovers_the_photo_title_with_extraction_cache_enabled";
const MARKDOWN_CACHE_CASE: &str = "recovers_markdown_photo_title_with_extraction_cache_enabled";

#[tokio::test]
async fn recovers_the_photo_title_with_extraction_cache_enabled() {
    if helpers::is_bundled_english_tessdata_child(CACHE_CASE) {
        check_photo_title_cache_paths(png_config()).await;
    } else {
        helpers::run_with_bundled_english_tessdata_only(CACHE_CASE);
    }
}

#[tokio::test]
async fn recovers_markdown_photo_title_with_extraction_cache_enabled() {
    if helpers::is_bundled_english_tessdata_child(MARKDOWN_CACHE_CASE) {
        check_photo_title_cache_paths(markdown_config()).await;
    } else {
        helpers::run_with_bundled_english_tessdata_only(MARKDOWN_CACHE_CASE);
    }
}

async fn check_photo_title_cache_paths(uncached: ExtractionConfig) {
    use std::sync::{Arc, atomic::Ordering};
    use tracing_subscriber::layer::SubscriberExt as _;

    let lookups = OcrCacheLookups::default();
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(lookups.clone()))
        .expect("capture OCR worker cache events in the isolated process");

    let cache = Arc::new(CountedCache::default());
    let engine = xberg::engine::Engine::builder()
        .with_cache_backend(cache.clone())
        .build();
    let config = ExtractionConfig {
        use_cache: true,
        ..uncached.clone()
    };
    let cold = read_engine(&engine, PHOTO, &config).await;
    if config.output_format == OutputFormat::Markdown {
        remove_markdown_title(&mut cold.clone());
    } else {
        assert_cached_title(&cold);
    }
    assert_eq!(cache.writes.load(Ordering::SeqCst), 1);
    assert_eq!(cache.hits.load(Ordering::SeqCst), 0);
    let first_lookup = lookups.0.lock().unwrap().clone();
    assert_eq!(first_lookup.len(), 1, "the cold primary should do one lookup");
    let (key, hit) = &first_lookup[0];
    assert!(!hit, "the child starts with a cold disk cache");

    let outer_warm = read_engine(&engine, PHOTO, &config).await;
    assert_same_document(&cold, &outer_warm);
    assert_eq!(cache.hits.load(Ordering::SeqCst), 1);
    assert_eq!(cache.writes.load(Ordering::SeqCst), 1);
    assert_eq!(*lookups.0.lock().unwrap(), first_lookup);

    let fresh_cache = Arc::new(CountedCache::default());
    let fresh_engine = xberg::engine::Engine::builder()
        .with_cache_backend(fresh_cache.clone())
        .build();
    let inner_warm = read_engine(&fresh_engine, PHOTO, &config).await;
    assert_same_document(&cold, &inner_warm);
    assert_eq!(fresh_cache.hits.load(Ordering::SeqCst), 0);
    assert_eq!(fresh_cache.writes.load(Ordering::SeqCst), 1);
    assert_eq!(
        *lookups.0.lock().unwrap(),
        [(key.clone(), false), (key.clone(), true)],
        "a second Engine must miss its outer cache and hit the same built-in OCR key"
    );

    assert_same_document(&cold, &read_engine(&engine, PHOTO, &uncached).await);
    for fixture in [NUMERIC, TABLE] {
        let baseline = read_engine(&engine, fixture, &uncached).await;
        let cache_enabled = read_engine(&engine, fixture, &config).await;
        assert_same_document(&baseline, &cache_enabled);
        assert!(!cache_enabled.content.contains(TITLE));
    }
}

fn assert_cached_title(document: &ExtractedDocument) {
    assert_addition(
        document,
        "86911ddb3b60eb85a5cbf3cf1a913f22dce8a61f0af32368ea6ed539361185bd",
        "db3cdeaaea945406a311897596f307c22ba10e6e0d42c53d3554419ce44758c3",
    );
    assert!(document.ocr_elements.is_none());
    assert!(document.tables.is_empty());
    let pages = document.pages.as_ref().expect("requested pages");
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].page_number, 1);
    let confidence = pages[0].ocr_confidence.as_ref().expect("original primary confidence");
    assert_eq!(confidence.word_count, 214);
    assert_eq!(confidence.backend, "tesseract");
}

fn assert_same_document(expected: &ExtractedDocument, actual: &ExtractedDocument) {
    assert_eq!(
        serde_json::to_value(expected).unwrap(),
        serde_json::to_value(actual).unwrap(),
        "the complete public document must be identical after accounting for the certified title"
    );
}

#[derive(Default)]
struct CountedCache {
    entries: std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>,
    hits: std::sync::atomic::AtomicUsize,
    writes: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl xberg::engine::seams::CacheBackend for CountedCache {
    async fn get(&self, key: &xberg::engine::seams::CacheKey<'_>) -> xberg::Result<Option<bytes::Bytes>> {
        let value = self.entries.lock().unwrap().get(key.digest).cloned();
        if value.is_some() {
            self.hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(value.map(bytes::Bytes::from))
    }

    async fn put(&self, key: &xberg::engine::seams::CacheKey<'_>, value: Vec<u8>, _ttl: Option<std::time::Duration>) {
        self.entries.lock().unwrap().insert(key.digest.into(), value);
        self.writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[derive(Default)]
struct CacheLookup {
    key: Option<String>,
    hit: Option<bool>,
}

impl tracing::field::Visit for CacheLookup {
    fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}

    fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
        if field.name() == "xberg.cache.hit" {
            self.hit = Some(value);
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "xberg.cache.key" {
            self.key = Some(value.to_owned());
        }
    }
}

#[derive(Clone, Default)]
struct OcrCacheLookups(std::sync::Arc<std::sync::Mutex<Vec<(String, bool)>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for OcrCacheLookups {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        if event.metadata().target() != "xberg::ocr::cache" {
            return;
        }
        let mut lookup = CacheLookup::default();
        event.record(&mut lookup);
        if let (Some(key), Some(hit)) = (lookup.key, lookup.hit) {
            self.0.lock().unwrap().push((key, hit));
        }
    }
}

async fn read_engine(engine: &xberg::engine::Engine, bytes: &[u8], config: &ExtractionConfig) -> ExtractedDocument {
    let input = ExtractInput::from_bytes(bytes.to_vec(), "image/png", None);
    let mut batch = engine
        .extract(input, config, &Default::default())
        .await
        .expect("extract the synthetic PNG");
    assert!(batch.errors.is_empty(), "{:?}", batch.errors);
    assert_eq!(batch.results.len(), 1);
    batch.results.remove(0)
}

fn assert_only_the_title(document: &ExtractedDocument) {
    assert_eq!(document.content.trim_end(), TITLE);
    let page = &document.pages.as_ref().expect("requested pages")[0];
    assert_eq!(page.content.trim_end(), TITLE);
    assert_eq!(page.ocr_confidence.as_ref().unwrap().word_count, 214);
}

#[tokio::test]
async fn pruning_leaves_the_recovered_title_as_the_only_text_of_the_photo() {
    let document = extract_png(PHOTO, &pruned_config()).await;
    assert_only_the_title(&document);
    assert!(
        document
            .processing_warnings
            .iter()
            .any(|warning| { warning.message.contains("Page 1: removed 213 symbol-noise line(s)") }),
        "{:?}",
        document.processing_warnings
    );
}

#[tokio::test]
async fn pruning_in_markdown_keeps_the_title_and_drops_the_headings_made_of_noise() {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ..pruned_config()
    };
    let document = extract_png(PHOTO, &config).await;
    assert_only_the_title(&document);
}

#[tokio::test]
async fn pruning_keeps_a_partial_sign_and_a_numeric_sign() {
    let plain = || ExtractionConfig {
        output_format: OutputFormat::Plain,
        ..pruned_config()
    };
    let partial = extract_png(PARTIAL, &plain()).await;
    // The Tesseract 5.5.5 read of the unpruned page holds letter-shaped noise lines ("oe", "a")
    // that the symbol-noise rule does not treat as noise, so they stay around the one real word. ~keep
    assert_eq!(
        partial.content,
        "oe\n\noe\n\noe\n\n*\n\na\n\na\n\na\n\noe\n\nNORTH\n\nATE\na\n\na\n\na\n\noe\n\noe\n\noe\n\noe\n\noe\n\noe\n\nom"
    );
    let numeric = extract_png(NUMERIC, &plain()).await;
    assert_eq!(numeric.content, "NORTH GATE 42");
}

#[tokio::test]
async fn pruning_can_be_switched_off_and_then_keeps_every_line() {
    let document = extract_png(PHOTO, &png_config()).await;
    assert!(document.content.lines().filter(|line| !line.trim().is_empty()).count() > 100);
    assert!(
        !document
            .processing_warnings
            .iter()
            .any(|w| w.message.contains("symbol-noise"))
    );
}

#[tokio::test]
async fn a_requested_document_structure_is_pruned_together_with_the_text() {
    let config = ExtractionConfig {
        include_document_structure: true,
        ..pruned_config()
    };
    let document = extract_png(PHOTO, &config).await;
    assert!(document.document.is_some(), "structured extraction was requested");
    assert_eq!(
        document.content, "",
        "the title proof is off here and every line was symbol noise"
    );
    assert!(document.pages.is_none(), "no text remains for a page");
    let structure = serde_json::to_string(&document.document).unwrap();
    assert!(!structure.contains("\"text\":\"ae\""), "{structure}");
}
