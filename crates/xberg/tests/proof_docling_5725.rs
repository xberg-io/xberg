#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng",
    paddle_ocr
))]

mod helpers;

use sha2::{Digest, Sha256};
use xberg::types::formats::OcrTable;
use xberg::types::{NodeContent, OcrElementConfig};
use xberg::{ExtractionConfig, OcrConfig, PageConfig};

const SCAN_SHA256: &str = "874bada67b7bf700d42df25265823799955ae37ba3ec0e283747d1f2cd5d94f7";
const ENGLISH_SHA256: &str = "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2";
const CAPTION_START: &str = "Figure 4:";
/// The Figure 4 caption as the stored-scan read of page nine (#2578) spells it, one wrapped line
/// per line. Since 0d73a7dc33 rejects the false caption grid, that read replaces the rendered read
/// the grid used to keep, and it spells 355 of the digital `pdf/docling.pdf` page's words against
/// the rendered read's 291. ~keep
const CAPTION: &str = "Figure 4: Table 1 from the DocLayNet paper in the original PDF (A), as rendered Markdown (B)
and in JSON representation (C). Spanning table cells, such as the multi-column header triple inter-
annotator mAP@0.5-0.95 (%)\u{201d}, is repeated for each column in the Markdown representation (B),
which guarantees that every data point can be traced back to row and column headings only by its
grid coordinates in the table. In the JSON representation, the span information is reflected in the
fields of each table cell (C).";

fn caption_matches(text: &str) -> bool {
    if text.lines().any(|line| line.trim().is_empty()) {
        return false;
    }
    let normalize = |text: &str| {
        text.replace("inter-\nannotator", "inter-annotator")
            .replace("header \"triple inter-annotator", "header triple inter-annotator")
            .replace("header “triple inter-annotator", "header triple inter-annotator")
            .replace("mAP@0.5-0.95 (%)\"", "mAP@0.5-0.95 (%)”")
    };
    let actual = normalize(text);
    let expected = normalize(CAPTION);
    actual.split_ascii_whitespace().eq(expected.split_ascii_whitespace())
}

fn caption_parts(content: &str) -> Option<(&str, &str)> {
    let (marker, _) = content.match_indices(CAPTION_START).next()?;
    let (prefix, caption) = content.split_at(marker);
    (prefix.ends_with("\n\n")
        && caption.matches(CAPTION_START).count() == 1
        && !caption.ends_with('\n')
        && caption_matches(caption))
    .then_some((prefix, caption))
}

#[test]
fn docling_caption_matcher_accepts_only_known_local_variants() {
    let alternate = CAPTION
        .replace("header triple", "header \"triple")
        .replace("inter-\nannotator", "inter-annotator")
        .replace("(%)”", "(%)\"");
    assert!(caption_matches(CAPTION));
    assert!(caption_matches(&alternate));
    assert!(!caption_matches(&alternate.replace("each column", "each row")));
    assert!(!caption_matches(&alternate.replace("each column", "eachcolumn")));
    assert!(!caption_matches(&alternate.replace("guarantees", "guarantees\"")));
    assert!(!caption_matches(&alternate.replace("and in JSON", "\nand in JSON")));
    assert!(caption_parts(&format!("Prior words\n\n{alternate}")).is_some());
    assert!(caption_parts(&format!("Prior words\n{alternate}")).is_none());
}

#[derive(serde::Deserialize)]
struct SourceCaption {
    table: OcrTable,
}

#[test]
fn preserves_the_full_docling_caption_as_prose_on_page_nine_and_in_structure() {
    let path = helpers::get_test_file_path("pdf_scanned/docling_scanned.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("required scan {}: {error}", path.display()));
    assert_eq!(hex::encode(Sha256::digest(&bytes)), SCAN_SHA256);
    let source: SourceCaption = serde_json::from_str(include_str!("fixtures/ocr_caption_2530/p9-iterator.json"))
        .expect("the false caption grid of the rendered read");
    let models = tempfile::tempdir().expect("private test model directory");
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    assert_eq!(hex::encode(Sha256::digest(english)), ENGLISH_SHA256);
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        // The prefix digest and the six caption lines are the Plain rendering, not the Markdown default. ~keep
        output_format: xberg::OutputFormat::Plain,
        include_document_structure: true,
        ocr: Some(OcrConfig {
            tessdata_path: Some(models.path().to_path_buf()),
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let document = helpers::extract_bytes_document_blocking(&bytes, "application/pdf", &config).unwrap();
    let pages = &document.pages;
    assert_eq!(pages.len(), 9);
    let page = &pages[8];
    assert_eq!(page.page_number, 9);
    let confidence = page.ocr_confidence.as_ref().expect("accepted page OCR");
    assert_eq!(confidence.backend, "tesseract");
    assert_eq!(confidence.word_count, 522);
    assert!(document.ocr_elements.is_empty(), "internal evidence must stay private");

    assert_eq!(document.content.matches(CAPTION_START).count(), 1);
    assert_eq!(page.content.matches(CAPTION_START).count(), 1);
    assert!(
        !page.content.contains(source.table.markdown.trim()),
        "Figure 4 is still emitted as the exact false caption grid on page nine"
    );
    assert!(
        document.content.ends_with(&page.content),
        "page nine is the plain rendering that ends the document"
    );
    let (marker, _) = page
        .content
        .match_indices(CAPTION_START)
        .next()
        .expect("checked marker");
    let (preserved_prefix, caption) = page.content.split_at(marker);
    let structure = document.document.as_ref().expect("requested document structure");
    let (last_node, prefix_nodes) = structure.nodes.split_last().expect("the caption is the last node");
    let prefix_nodes = prefix_nodes
        .iter()
        .enumerate()
        .filter_map(|(index, node)| (node.page == Some(9)).then_some(index))
        .collect::<Vec<_>>();
    let nodes = structure
        .nodes
        .iter()
        .map(|node| (&node.content, node.parent, &node.children, node.page))
        .collect::<Vec<_>>();
    assert!(!prefix_nodes.is_empty(), "page-nine prefix has evidenced structure");
    let prefix_path = std::env::var_os("XBERG_DOCLING_PREFIX_RECEIPT").expect("runner-local prefix receipt path");
    std::fs::write(
        prefix_path,
        serde_json::to_vec(&(preserved_prefix, &prefix_nodes, &nodes)).unwrap(),
    )
    .expect("record the two public-fixture fields for local comparison");
    let page_caption_matches = caption_parts(&page.content).is_some();
    let node_caption_matches = last_node.page == Some(9)
        && matches!(&last_node.content, NodeContent::Paragraph { text } if caption_matches(text));
    eprintln!(
        "\ncaption route=page_nine markers=1 words={} prefix_nodes={} tables={} page_matches={page_caption_matches} node_matches={node_caption_matches}",
        caption.split_ascii_whitespace().count(),
        prefix_nodes.len(),
        page.tables.len(),
    );
    assert!(page_caption_matches, "one complete caption at a prose boundary");
    assert!(
        node_caption_matches,
        "one complete caption in the final page-nine paragraph"
    );

    assert!(page.tables.is_empty());
    assert!(
        document.tables.is_empty(),
        "the page-one abstract is prose, not the false grid the rendered read made of it"
    );

    let mut control_config = config;
    control_config.ocr.as_mut().unwrap().element_config = Some(OcrElementConfig::default());
    let control = helpers::extract_bytes_document_blocking(&bytes, "application/pdf", &control_config).unwrap();
    let original_pages = &control.pages;
    assert_eq!(original_pages.len(), 9);
    assert_eq!(control.content, document.content, "Plain document text is unchanged");
    assert_eq!(
        serde_json::to_value(&original_pages[..8]).unwrap(),
        serde_json::to_value(&pages[..8]).unwrap()
    );
    assert!(control.tables.is_empty());
    assert_eq!(original_pages[8].content, page.content);
}

type CachePublicationCounts = std::collections::BTreeMap<&'static str, usize>;

#[derive(Clone, Default)]
struct CachePublicationTrace(std::sync::Arc<std::sync::Mutex<CachePublicationCounts>>);

impl CachePublicationTrace {
    fn take(&self) -> CachePublicationCounts {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for CachePublicationTrace {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let mut category = CachePublicationCategory::default();
        event.record(&mut category);
        if let Some(category) = category.0 {
            *self.0.lock().unwrap().entry(category).or_default() += 1;
        }
    }
}

#[derive(Default)]
struct CachePublicationCategory(Option<&'static str>);

impl tracing::field::Visit for CachePublicationCategory {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() != "message" {
            return;
        }
        self.0 = Some(match format!("{value:?}").as_str() {
            "read_cache_disabled" => "read_cache_disabled",
            "read_orientation_failed" => "read_orientation_failed",
            "read_stopped" => "read_stopped",
            "read_defer_eligible" => "read_defer_eligible",
            "read_models_not_current" => "read_models_not_current",
            "queue_enqueued" => "queue_enqueued",
            "queue_saturated" => "queue_saturated",
            "queue_already_closed" => "queue_already_closed",
            "finish_empty" => "finish_empty",
            "finish_with_pending" => "finish_with_pending",
            "finish_stopped" => "finish_stopped",
            "finish_invalidated" => "finish_invalidated",
            "drain_stopped" => "drain_stopped",
            "write_invoked" => "write_invoked",
            "OCR cache write" => "write_published",
            "Failed to cache the OCR result; the next identical request will re-run OCR" => "write_failed",
            "Discarding an undecodable OCR cache entry and re-running OCR" => "read_undecodable",
            "OCR cache entry lacks typed read evidence; re-running OCR" => "read_missing_evidence",
            "OCR cache writes over the per-request bound were not queued; those pages are not cached" => "queue_bound",
            "Tesseract model changed during extraction"
            | "Could not validate Tesseract model at extraction boundary"
            | "Tesseract model files changed during use; skipping cache reuse and discarding native state"
            | "Could not finish OCR model validation" => "model_validation",
            "script retry skipped or changed; bypassing result cache" => "script_retry",
            "Source quantity reader unavailable; skipping OCR result cache publication" => "quantity_retry",
            _ => return,
        });
    }
}

#[tokio::test]
async fn caption_prose_is_identical_with_the_caches_cold_warm_and_off() {
    const CASE: &str = "caption_prose_is_identical_with_the_caches_cold_warm_and_off";
    if !helpers::is_private_cache_child(CASE) {
        helpers::run_with_private_cache(CASE);
        return;
    }
    use tracing_subscriber::layer::SubscriberExt as _;
    let trace = helpers::OcrCacheTrace::default();
    let publication = CachePublicationTrace::default();
    tracing::subscriber::set_global_default(
        tracing_subscriber::registry()
            .with(trace.clone())
            .with(publication.clone()),
    )
    .expect("the child process installs one subscriber");
    let path = helpers::get_test_file_path("pdf_scanned/docling_scanned.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("required scan {}: {error}", path.display()));
    assert_eq!(hex::encode(Sha256::digest(&bytes)), SCAN_SHA256);
    let models = tempfile::tempdir().expect("private test model directory");
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    assert_eq!(hex::encode(Sha256::digest(english)), ENGLISH_SHA256);
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    // No extraction cache backend, so the second cached run reaches the warm OCR cache. ~keep
    let engine = xberg::engine::Engine::builder()
        .with_cache_backend(std::sync::Arc::new(xberg::engine::seams::NoopCache))
        .build();
    let verdicts = std::cell::RefCell::new(Vec::new());
    let read = async |mode: &str, use_cache: bool| {
        let config = ExtractionConfig {
            use_cache,
            include_document_structure: true,
            output_format: xberg::OutputFormat::Plain,
            // The default limit refuses the second read of three pages, and a refused read has no
            // result that the cache could hold. ~keep
            security_limits: Some(xberg::extractors::security::SecurityLimits {
                max_content_size: 512 * 1024 * 1024,
                ..Default::default()
            }),
            ocr: Some(OcrConfig {
                tessdata_path: Some(models.path().to_path_buf()),
                ..Default::default()
            }),
            pages: Some(PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let output = engine
            .extract(
                xberg::ExtractInput::from_bytes(bytes.clone(), "application/pdf", None),
                &config,
                &Default::default(),
            )
            .await
            .expect("extract the pinned scan");
        eprintln!(
            "\ncaption cache_result mode={mode} results={} errors={}",
            output.results.len(),
            output.errors.len()
        );
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        let [document] = <[_; 1]>::try_from(output.results).unwrap();
        let page_matches = document.pages.get(8).is_some_and(|page| {
            document.pages.len() == 9
                && page.page_number == 9
                && page.tables.is_empty()
                && document.content.ends_with(&page.content)
                && caption_parts(&page.content).is_some()
        });
        let structure_matches = document
            .document
            .as_ref()
            .and_then(|structure| structure.nodes.last())
            .is_some_and(|node| {
                node.page == Some(9)
                    && matches!(&node.content, NodeContent::Paragraph { text } if caption_matches(text))
            });
        let caption_matches = document.content.matches(CAPTION_START).count() == 1;
        eprintln!(
            "\ncaption cache_doc mode={mode} method={:?} pages={} tables={} page_caption={page_matches} structure_caption={structure_matches} document_caption={caption_matches}",
            document.extraction_method,
            document.pages.len(),
            document.tables.len()
        );
        verdicts.borrow_mut().push((
            use_cache,
            page_matches && structure_matches && caption_matches && document.tables.is_empty(),
        ));
        serde_json::to_value((&document.content, &document.tables, &document.pages, &document.document)).unwrap()
    };
    let cache_dir =
        std::path::PathBuf::from(std::env::var_os("XBERG_CACHE_DIR").expect("private cache directory")).join("ocr");
    let mut baseline = None;
    let mut observations = Vec::new();
    let mut has_all_trace_stages = true;
    for (mode, use_cache) in [("off", false), ("cold", true), ("warm", true)] {
        let output = read(mode, use_cache).await;
        let control = baseline.get_or_insert_with(|| output.clone());
        let snapshot = output.as_array().expect("four output fields");
        let control = control.as_array().expect("four baseline fields");
        let field_matches: Vec<_> = snapshot
            .iter()
            .zip(control)
            .map(|(field, original)| field == original)
            .collect();
        let lookups = trace.take_lookups();
        let hits = lookups.iter().filter(|&&hit| hit).count();
        let misses = lookups.len() - hits;
        let cache_entries = count_ocr_cache_entries(&cache_dir);
        let counters = publication.take();
        eprintln!(
            "\ncaption cache_probe mode={mode} hits={hits} misses={misses} entries={cache_entries} captures={} fields_match={field_matches:?} publication={:?}",
            trace.take_region_captures(),
            counters,
        );
        has_all_trace_stages &= counters.contains_key("finish_empty") || counters.contains_key("finish_with_pending");
        if use_cache && misses > 0 {
            has_all_trace_stages &= [
                "read_orientation_failed",
                "read_stopped",
                "read_defer_eligible",
                "read_models_not_current",
            ]
            .into_iter()
            .any(|reason| counters.contains_key(reason));
        }
        observations.push((hits, misses, field_matches));
    }
    let [
        (off_hits, off_misses, off_fields),
        (_, cold_misses, cold_fields),
        (warm_hits, warm_misses, warm_fields),
    ] = observations.as_slice()
    else {
        panic!("the three cache modes must each run");
    };
    assert!(
        has_all_trace_stages,
        "cache modes must observe admission and request-queue completion"
    );
    for fields in [off_fields, cold_fields, warm_fields] {
        assert_eq!(
            *fields, [true; 4],
            "content, tables, pages and document structure must match"
        );
    }
    assert_eq!((*off_hits, *off_misses), (0, 0), "off must perform no OCR cache lookup");
    assert!(*cold_misses > 0, "cold must miss at least one OCR cache entry");
    assert!(
        *warm_hits > 0 && *warm_misses == 0,
        "warm must answer every OCR lookup from cache"
    );
    let verdicts = verdicts.into_inner();
    eprintln!(
        "\ncaption route=cache_parity reads={} modes=[off,cold,warm]",
        verdicts.len()
    );
    assert_eq!(verdicts, [(false, true), (true, true), (true, true)]);
}

fn count_ocr_cache_entries(cache_dir: &std::path::Path) -> usize {
    match std::fs::read_dir(cache_dir) {
        Ok(entries) => entries
            .map(|entry| entry.expect("read private OCR cache entry"))
            .filter(|entry| entry.path().extension().is_some_and(|extension| extension == "msgpack"))
            .count(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(_) => panic!("read private OCR cache directory"),
    }
}
