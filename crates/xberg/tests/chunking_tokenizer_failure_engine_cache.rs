//! The engine's outer cache (bytes input and batches) must not serve a result chunked while a
//! registered tokenizer backend failed, and stores nothing chunked by a registered backend.
#![cfg(all(feature = "chunking-tokenizers", feature = "tokio-runtime"))]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use xberg::core::config::{ExtractInput, ExtractionConfig};
use xberg::engine::Engine;
use xberg::engine::seams::{CacheBackend, CacheKey};
use xberg::plugins::{Plugin, TokenizerBackend, register_tokenizer_backend, unregister_tokenizer_backend};
use xberg::{ChunkSizing, ChunkerType, ChunkingConfig, ExtractedDocument, Result};

#[derive(Default)]
struct MemoryCache {
    values: Mutex<HashMap<String, Vec<u8>>>,
    puts: AtomicUsize,
}

#[async_trait]
impl CacheBackend for MemoryCache {
    async fn get(&self, key: &CacheKey<'_>) -> Result<Option<bytes::Bytes>> {
        Ok(self
            .values
            .lock()
            .unwrap()
            .get(key.digest)
            .cloned()
            .map(bytes::Bytes::from))
    }

    async fn put(&self, key: &CacheKey<'_>, value: Vec<u8>, _ttl: Option<std::time::Duration>) {
        self.puts.fetch_add(1, Ordering::SeqCst);
        self.values.lock().unwrap().insert(key.digest.to_string(), value);
    }
}

/// Passes the registration probe (single characters count 1), then counts zero while `failing`.
struct SwitchableTokenizer {
    name: &'static str,
    failing: Arc<AtomicBool>,
}

impl Plugin for SwitchableTokenizer {
    fn name(&self) -> &str {
        self.name
    }
    fn version(&self) -> String {
        "1.0.0".to_string()
    }
    fn initialize(&self) -> Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

impl TokenizerBackend for SwitchableTokenizer {
    fn count_tokens(&self, text: &str) -> usize {
        if text.chars().count() > 1 && self.failing.load(Ordering::SeqCst) {
            0
        } else {
            text.split_whitespace().count().max(1)
        }
    }
}

fn config(backend: &str) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: true,
        chunking: Some(ChunkingConfig {
            max_size: 20,
            overlap: 0,
            chunker_type: ChunkerType::Text,
            sizing: ChunkSizing::Tokenizer {
                model: backend.to_string(),
                cache_dir: None,
            },
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn input() -> ExtractInput {
    ExtractInput::from_bytes(
        b"alpha bravo charlie delta echo foxtrot golf hotel".to_vec(),
        "text/plain",
        None,
    )
}

fn warned(document: &ExtractedDocument) -> bool {
    document.processing_warnings.iter().any(|w| w.source == "chunking")
}

fn counted(document: &ExtractedDocument) -> bool {
    document
        .chunks
        .as_ref()
        .unwrap()
        .iter()
        .all(|c| c.metadata.token_count.is_some())
}

async fn heal_then_extract_again(batch: bool, backend: &'static str) {
    let failing = Arc::new(AtomicBool::new(true));
    register_tokenizer_backend(Arc::new(SwitchableTokenizer {
        name: backend,
        failing: failing.clone(),
    }))
    .unwrap();
    let cache = Arc::new(MemoryCache::default());
    let engine = Engine::builder().with_cache_backend(cache.clone()).build();
    let config = config(backend);
    let run = || async {
        if batch {
            engine
                .extract_batch(vec![input()], &config, &Default::default())
                .await
                .unwrap()
                .results
                .remove(0)
        } else {
            engine
                .extract(input(), &config, &Default::default())
                .await
                .unwrap()
                .results
                .remove(0)
        }
    };

    let degraded = run().await;
    assert!(warned(&degraded), "{:?}", degraded.processing_warnings);

    failing.store(false, Ordering::SeqCst);
    let healed = run().await;
    unregister_tokenizer_backend(backend).unwrap();

    assert!(
        !warned(&healed),
        "the degraded result was served from the engine cache: {:?}",
        healed.processing_warnings
    );
    assert!(counted(&healed));
    assert_eq!(cache.puts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_bytes_result_chunked_while_the_tokenizer_failed_is_not_served_from_the_engine_cache() {
    heal_then_extract_again(false, "tokenizer-failure-engine-cache-bytes").await;
}

#[tokio::test]
async fn a_batch_result_chunked_while_the_tokenizer_failed_is_not_served_from_the_engine_cache() {
    heal_then_extract_again(true, "tokenizer-failure-engine-cache-batch").await;
}
