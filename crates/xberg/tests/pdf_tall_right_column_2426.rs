#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng"
))]

mod helpers;

use sha2::{Digest, Sha256};

const FIRST: &str =
    "Lorem Ipsum is simply dummy text of the printing and typesetting industry. Lorem Ipsum has been the";
const SECOND: &str =
    "industry's standard dummy text ever since the 1500s, when an unknown printer took a galley of type and";
const THIRD: &str = "scrambled it to make a type specimen book";
const ORDINALS: [char; 6] = ['1', '2', '3', '1', '2', '3'];

fn sha(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes))
}

// The stock read comes from the same run, because Tesseract's low-confidence text on this page
// differs between x86_64 and aarch64. Only the recovery's effect on that text is pinned. ~keep
fn assert_projection(content: &str, stock: &str) {
    // The empty page marker of the baseline leaves its separator before the text. ~keep
    let stock = stock.trim_start_matches('\n');
    assert!(content.len() > stock.len(), "right-column recovery absent");
    let cut: usize = content
        .chars()
        .zip(stock.chars())
        .take_while(|(left, right)| left == right)
        .map(|(character, _)| character.len_utf8())
        .sum();
    let end = cut + content.len() - stock.len();
    let inserted = &content[cut..end];
    let original = [&content[..cut], &content[end..]].concat();
    assert_eq!(original, stock, "OCR text around the recovered lines changed");
    let lines: Vec<_> = inserted
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(lines.len(), 18);
    for (row, number) in lines.as_chunks::<3>().0.iter().zip(ORDINALS) {
        let marked = row[0].strip_prefix(number).expect("exact source ordinal");
        let body = marked.strip_prefix(['.', ',']).unwrap_or(marked);
        assert_eq!(body.strip_prefix(' '), Some(FIRST));
        assert_eq!(row[1..], [SECOND, THIRD]);
    }
}

fn pinned_guide_page(page: u32) -> Vec<u8> {
    let path = helpers::get_test_documents_dir().join("pdf/sharable_web_guide.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("required source {}: {error}", path.display()));
    assert_eq!(
        sha(&bytes),
        "04c76db01e20d7641e886b2403bea2df5757dfe9b4be7a283ee44d1861081a06"
    );
    let (mut document, _) = helpers::isolate_pdf_page(&bytes, page);
    let mut isolated = Vec::new();
    document.save_to(&mut isolated).expect("serialize isolated source page");
    isolated
}

fn pinned_page() -> Vec<u8> {
    let isolated = pinned_guide_page(4);
    assert_source_image(&isolated);
    isolated
}

fn synthetic_singleton_filter_page() -> Vec<u8> {
    let mut document = lopdf::Document::load_mem(&pinned_page()).unwrap();
    let mut changed = 0;
    for object in document.objects.values_mut() {
        let Ok(stream) = object.as_stream_mut() else {
            continue;
        };
        if stream.dict.get(b"Subtype").and_then(lopdf::Object::as_name).ok() != Some(b"Image".as_slice()) {
            continue;
        }
        assert_eq!(stream.dict.get(b"Filter").unwrap().as_name().unwrap(), b"FlateDecode");
        stream
            .dict
            .set("Filter", vec![lopdf::Object::Name(b"FlateDecode".to_vec())]);
        changed += 1;
    }
    assert_eq!(changed, 1, "change only the source image filter spelling");
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    assert_source_image(&bytes);
    bytes
}

fn assert_source_image(bytes: &[u8]) {
    let page = lopdf::Document::load_mem(bytes).expect("reopen isolated PDF");
    let pages = page.get_pages();
    let page_id = pages[&1];
    let images = page.get_page_images(page_id).expect("read isolated image");
    let [image] = images.as_slice() else {
        panic!("one painted source image")
    };
    assert_eq!(
        (image.width, image.height, image.bits_per_component),
        (1856, 12303, Some(8))
    );
    assert_eq!(
        sha(image.content),
        "c6c2e5126ad245cb13541d615fdcc28cb950055fc28c08950c12a17f07251fa3"
    );
    let (_, indexed) = page.dereference(image.origin_dict.get(b"ColorSpace").unwrap()).unwrap();
    let palette = &indexed.as_array().unwrap()[3];
    let (_, palette) = page.dereference(palette).unwrap();
    assert_eq!(
        sha(palette.as_stream().unwrap().decompressed_content().unwrap()),
        "5e025eac07f934aece65431fc7309fa0248882b891845d62323537e1dfc4e503"
    );
    let paint = page.get_page_content(page_id);
    assert_eq!(
        std::str::from_utf8(&paint)
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>(),
        [
            "q",
            "1855.7700043",
            "0",
            "0",
            "12301.4600067",
            "0",
            "0",
            "cm",
            "/Im0",
            "Do",
            "Q"
        ]
    );
}

fn write_english_model(directory: &std::path::Path) {
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English data");
    assert_eq!(
        sha(english),
        "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"
    );
    std::fs::write(directory.join("eng.traineddata"), english).expect("write private English data");
}

fn pinned_config(use_cache: bool, use_ocr_cache: bool, tessdata: &std::path::Path) -> xberg::ExtractionConfig {
    let mut config: xberg::ExtractionConfig = serde_json::from_str(
        r#"{"use_cache":false,"ocr":{"backend":"tesseract","language":["eng"]},"pages":{"extract_pages":true}}"#,
    )
    .unwrap();
    // Plain text keeps the source lines, which `assert_projection` compares one by one. ~keep
    config.output_format = xberg::OutputFormat::Plain;
    config.use_cache = use_cache;
    let ocr = config.ocr.as_mut().unwrap();
    ocr.tessdata_path = Some(tessdata.to_path_buf());
    ocr.backend_options = Some(serde_json::json!({"use_cache": use_ocr_cache}));
    config
}

async fn read_stock(bytes: &[u8], tessdata: &std::path::Path) -> xberg::types::ExtractedDocument {
    let config = pinned_config(false, false, tessdata);
    read_stock_with(bytes, config).await
}

/// Page markers turn the right-column recovery off, and an empty marker leaves the text unchanged. ~keep
async fn read_stock_with(bytes: &[u8], mut config: xberg::ExtractionConfig) -> xberg::types::ExtractedDocument {
    let pages = config.pages.as_mut().unwrap();
    pages.insert_page_markers = true;
    pages.marker_format = String::new();
    read_pinned(&xberg::engine::Engine::new_default(), bytes, &config).await
}

async fn read_pinned(
    engine: &xberg::engine::Engine,
    bytes: &[u8],
    config: &xberg::ExtractionConfig,
) -> xberg::types::ExtractedDocument {
    let output = engine
        .extract(
            xberg::ExtractInput::from_bytes(bytes.to_vec(), "application/pdf", Some("page4.pdf".into())),
            config,
            &Default::default(),
        )
        .await
        .unwrap();
    assert!(output.errors.is_empty());
    assert_eq!(output.results.len(), 1);
    output.results.into_iter().next().unwrap()
}

#[tokio::test]
async fn ordered_right_column_adds_only_source_lines_and_preserves_both_original_projections() {
    let tessdata = tempfile::tempdir().expect("private tessdata directory");
    write_english_model(tessdata.path());
    let bytes = pinned_page();
    let config = pinned_config(false, false, tessdata.path());
    let doc = read_pinned(&xberg::engine::Engine::new_default(), &bytes, &config).await;
    let stock = read_stock(&bytes, tessdata.path()).await;
    let [page] = doc.pages.as_ref().unwrap().as_slice() else {
        panic!("exactly one page")
    };
    let [stock_page] = stock.pages.as_ref().unwrap().as_slice() else {
        panic!("exactly one stock page")
    };
    assert_eq!(page.page_number, 1);
    let [table] = doc.tables.as_slice() else {
        panic!("the original table survives")
    };
    let [page_table] = page.tables.as_slice() else {
        panic!("the original page table survives")
    };
    assert_eq!(
        serde_json::to_value(table).unwrap(),
        serde_json::to_value(page_table.as_ref()).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&doc.tables).unwrap(),
        serde_json::to_value(&stock.tables).unwrap()
    );
    assert_projection(&doc.content, &stock.content);
    assert_projection(&page.content, &stock_page.content);
}

/// The words of `content`, without the escapes Markdown adds.
fn words(content: &str) -> Vec<String> {
    content
        .replace('\\', "")
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// Markdown merges a second read of the page, whose noise fills the place of the column, and joins the
/// lines of a paragraph. The column is added once and every other word stays as it was.
#[tokio::test]
async fn markdown_adds_the_right_column_once_and_keeps_every_other_word() {
    let tessdata = tempfile::tempdir().expect("private tessdata directory");
    write_english_model(tessdata.path());
    let bytes = pinned_page();
    let mut config = pinned_config(false, false, tessdata.path());
    config.output_format = xberg::OutputFormat::Markdown;
    let mut stock_config = pinned_config(false, false, tessdata.path());
    stock_config.output_format = xberg::OutputFormat::Markdown;
    let doc = read_pinned(&xberg::engine::Engine::new_default(), &bytes, &config).await;
    let stock = read_stock_with(&bytes, stock_config).await;

    let read = words(&doc.content);
    let mut added = read
        .strip_prefix(words(&stock.content).as_slice())
        .expect("the page keeps its words");
    for number in ORDINALS {
        let (marker, rest) = added.split_first().expect("six numbered entries");
        assert_eq!(marker.trim_end_matches(['.', ',']), number.to_string());
        let entry = words(&[FIRST, SECOND, THIRD].join(" "));
        added = rest.strip_prefix(entry.as_slice()).expect("the whole entry");
    }
    assert!(added.is_empty(), "{added:?}");
}

#[tokio::test]
async fn synthetic_singleton_flate_spelling_preserves_the_certified_right_column_and_original_table() {
    let tessdata = tempfile::tempdir().expect("private tessdata directory");
    write_english_model(tessdata.path());
    let bytes = synthetic_singleton_filter_page();
    let config = pinned_config(false, false, tessdata.path());
    let doc = read_pinned(&xberg::engine::Engine::new_default(), &bytes, &config).await;
    let stock = read_stock(&bytes, tessdata.path()).await;
    assert_eq!(doc.tables.len(), 1);
    assert_eq!(
        serde_json::to_value(&doc.tables).unwrap(),
        serde_json::to_value(&stock.tables).unwrap()
    );
    let [page] = doc.pages.as_deref().unwrap() else {
        panic!("one original guide page")
    };
    let [stock_page] = stock.pages.as_deref().unwrap() else {
        panic!("one original stock guide page")
    };
    assert_eq!(
        serde_json::to_value(page.tables.iter().map(AsRef::as_ref).collect::<Vec<_>>()).unwrap(),
        serde_json::to_value(stock_page.tables.iter().map(AsRef::as_ref).collect::<Vec<_>>()).unwrap()
    );
    assert_projection(&doc.content, &stock.content);
    assert_projection(&page.content, &stock_page.content);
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
        let bytes = self.entries.lock().unwrap().get(key.digest).cloned();
        if bytes.is_some() {
            self.hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(bytes.map(bytes::Bytes::from))
    }

    async fn put(&self, key: &xberg::engine::seams::CacheKey<'_>, bytes: Vec<u8>, _ttl: Option<std::time::Duration>) {
        self.entries.lock().unwrap().insert(key.digest.into(), bytes);
        self.writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

const CACHED_STRIPS_CASE: &str = "cached_pdf_recovers_the_same_certified_strips_on_cold_and_warm_reads";

#[tokio::test]
async fn cached_pdf_recovers_the_same_certified_strips_on_cold_and_warm_reads() {
    use std::sync::{Arc, atomic::Ordering};

    if !helpers::is_bundled_english_tessdata_child(CACHED_STRIPS_CASE) {
        helpers::run_with_bundled_english_tessdata_only(CACHED_STRIPS_CASE);
        return;
    }

    let tessdata = tempfile::tempdir().expect("private tessdata directory");
    write_english_model(tessdata.path());
    let bytes = pinned_page();
    let config = pinned_config(true, false, tessdata.path());
    let cache = Arc::new(CountedCache::default());
    let engine = xberg::engine::Engine::builder()
        .with_cache_backend(cache.clone())
        .build();
    let cold = read_pinned(&engine, &bytes, &config).await;
    let stock = read_stock(&bytes, tessdata.path()).await;
    assert_projection(&cold.content, &stock.content);
    assert_projection(
        &cold.pages.as_deref().unwrap()[0].content,
        &stock.pages.as_deref().unwrap()[0].content,
    );
    assert_eq!(cache.hits.load(Ordering::SeqCst), 0);
    assert_eq!(cache.writes.load(Ordering::SeqCst), 1);

    let warm = read_pinned(&engine, &bytes, &config).await;
    assert_eq!(cache.hits.load(Ordering::SeqCst), 1);
    assert_eq!(cache.writes.load(Ordering::SeqCst), 1);
    assert_eq!(
        serde_json::to_value(&warm).unwrap(),
        serde_json::to_value(&cold).unwrap()
    );
}

#[tokio::test]
async fn recovery_is_identical_with_the_caches_cold_warm_and_off() {
    const CASE: &str = "recovery_is_identical_with_the_caches_cold_warm_and_off";
    if !helpers::is_private_cache_child(CASE) {
        helpers::run_with_private_cache(CASE);
        return;
    }
    let trace = helpers::OcrCacheTrace::install();
    let tessdata = tempfile::tempdir().expect("private tessdata directory");
    write_english_model(tessdata.path());
    let bytes = pinned_page();
    // No extraction cache backend, so the second cached run reaches the warm OCR cache. ~keep
    let engine = xberg::engine::Engine::builder()
        .with_cache_backend(std::sync::Arc::new(xberg::engine::seams::NoopCache))
        .build();
    let read = async |use_cache: bool| {
        let config = pinned_config(use_cache, use_cache, tessdata.path());
        let document = read_pinned(&engine, &bytes, &config).await;
        assert_eq!(document.content.matches(FIRST).count(), ORDINALS.len());
        serde_json::to_value((&document.content, &document.tables, &document.pages)).unwrap()
    };
    trace.assert_identical_cold_warm_and_off(read).await;
}

/// A region capture read keeps receipts that no cache entry holds, so it never takes a result from
/// the OCR cache. The warm result comes from the extraction cache and equals the live ones.
#[tokio::test]
async fn region_hocr_capture_is_identical_with_the_caches_cold_warm_and_off() {
    use std::sync::{Arc, atomic::Ordering};

    const CASE: &str = "region_hocr_capture_is_identical_with_the_caches_cold_warm_and_off";
    if !helpers::is_bundled_english_tessdata_child(CASE) {
        helpers::run_with_bundled_english_tessdata_only(CASE);
        return;
    }
    let trace = helpers::OcrCacheTrace::install();

    let tessdata = tempfile::tempdir().expect("private tessdata directory");
    write_english_model(tessdata.path());
    let bytes = pinned_page();
    let cache = Arc::new(CountedCache::default());
    let engine = xberg::engine::Engine::builder()
        .with_cache_backend(cache.clone())
        .build();
    let read = async |use_cache: bool| {
        let mut config = pinned_config(use_cache, use_cache, tessdata.path());
        config.ocr.as_mut().unwrap().backend_options =
            Some(serde_json::json!({"use_cache": use_cache, "source_region_recovery": true}));
        read_pinned(&engine, &bytes, &config).await
    };
    let text = |document: &xberg::types::ExtractedDocument| {
        serde_json::to_value((&document.content, &document.tables, &document.pages)).unwrap()
    };

    let uncached = read(false).await;
    assert!(trace.take_region_captures() > 0, "no read asked for region capture");
    let cold = read(true).await;
    assert!(trace.take_region_captures() > 0, "the cold read did not capture");
    assert_eq!(
        (cache.hits.load(Ordering::SeqCst), cache.writes.load(Ordering::SeqCst)),
        (0, 1)
    );
    let warm = read(true).await;
    assert_eq!(trace.take_region_captures(), 0, "the warm result was read again");
    assert_eq!(
        (cache.hits.load(Ordering::SeqCst), cache.writes.load(Ordering::SeqCst)),
        (1, 1)
    );
    assert_eq!(
        trace.take_lookups(),
        Vec::<bool>::new(),
        "a capture read looked up the OCR cache"
    );
    assert_eq!(text(&cold), text(&uncached), "cold");
    assert_eq!(
        serde_json::to_value(&warm).unwrap(),
        serde_json::to_value(&cold).unwrap(),
        "warm"
    );
}

#[tokio::test]
async fn indexed_rgb_guide_page_reports_general_strip_route_decline() {
    let tessdata = tempfile::tempdir().expect("private tessdata directory");
    write_english_model(tessdata.path());
    let config = pinned_config(false, false, tessdata.path());
    let read = read_pinned(&xberg::engine::Engine::new_default(), &pinned_guide_page(8), &config).await;
    assert!(read.tables.is_empty());
    assert!(!read.content.trim().is_empty());
    assert!(read.processing_warnings.iter().any(|warning| {
        warning
            .message
            .contains("the general strip route declined the 8-bit Indexed RGB scan")
    }));
}
