//! Regression test for issue #3044: chunk embedding runs model batches on the extraction's own
//! task, so the time limit could not fire during it and a long document never returned.
//!
//! The case needs the embeddings of a 570-chunk book to outlast a limit that the text loop meets,
//! which holds only for an unoptimized build. The unit tests that request the stop on the token
//! cover every profile.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![cfg(all(feature = "pdf", feature = "tokio-runtime", feature = "embeddings", debug_assertions))]

mod helpers;
use helpers::{extract_uri_document, get_test_documents_dir};
use std::time::{Duration, Instant};
use xberg::core::config::{ChunkingConfig, EmbeddingConfig, EmbeddingModelType, ExtractionConfig};

const FIXTURE: &str = "pdf/a_course_in_machine_learning_ciml_v0_9_all.pdf";
/// Time past the text loop that the limit leaves for embedding.
const EMBEDDING_BUDGET: Duration = Duration::from_secs(8);

fn embedding_config() -> EmbeddingConfig {
    EmbeddingConfig {
        model: EmbeddingModelType::Preset {
            name: "gte-modernbert-base".to_string(),
        },
        ..EmbeddingConfig::default()
    }
}

fn config(secs: u64, embed: bool) -> ExtractionConfig {
    xberg::configure_runtime(&xberg::ConcurrencyConfig {
        max_threads: Some(1),
        max_concurrent_ocr: None,
    })
    .expect("size the process before the first extraction");
    ExtractionConfig {
        use_cache: false,
        extraction_timeout_secs: secs,
        chunking: Some(ChunkingConfig {
            embedding: embed.then(embedding_config),
            ..ChunkingConfig::default()
        }),
        ..Default::default()
    }
}

/// Needs the `gte-modernbert-base` model in the local cache (`HF_HUB_OFFLINE=1` works).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "wall-clock: needs the cached gte-modernbert-base model and embeddings that outlast the text loop plus 8 s; the unit tests are the guard"]
async fn test_chunk_embedding_that_outlasts_the_limit_returns_its_chunks_without_vectors() {
    let path = get_test_documents_dir().join(FIXTURE);
    assert!(
        path.exists(),
        "corpus fixture {path:?} is missing: this test needs the test_documents corpus"
    );

    // Loading the model session cannot be interrupted and takes tens of seconds on a loaded machine,
    // so the limit is measured against batches of a loaded model, which is what it bounds.
    xberg::embed_texts(&["warm up".to_string()], &embedding_config(), xberg::EmbedRole::Raw)
        .expect("the model must be cached locally");

    let started = Instant::now();
    extract_uri_document(&path, None, &config(600, false))
        .await
        .expect("extraction without embeddings");
    let text_time = started.elapsed();
    let limit = Duration::from_secs((text_time + EMBEDDING_BUDGET).as_secs() + 1);

    // No elapsed-time bound: an embedding stage that ignores the stop either runs to the end and
    // attaches every vector, or holds the task past the grace and ends in `Timeout`; the vector and
    // warning assertions below fail on both.
    let result = extract_uri_document(&path, None, &config(limit.as_secs(), true))
        .await
        .unwrap_or_else(|error| panic!("expected a result with the chunks, got {error}"));
    let chunks = result.chunks.as_deref().expect("the chunks are kept");
    assert!(!chunks.is_empty());
    assert!(
        chunks.iter().all(|chunk| chunk.embedding.is_none()),
        "a stopped embedding stage attaches no vector"
    );
    assert!(
        result.processing_warnings.iter().any(|warning| {
            (warning.source == "time_limit" || warning.source == "pdf_time_limit")
                && warning.message.contains("chunk embeddings")
        }),
        "the dropped stage must be reported: {:?}",
        result.processing_warnings
    );
}
