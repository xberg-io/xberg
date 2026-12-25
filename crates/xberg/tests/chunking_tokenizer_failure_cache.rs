//! A document chunked while a registered tokenizer backend failed is degraded: it carries a
//! `chunking` warning and no token counts. It must not be served once the backend works again, and
//! nothing chunked by a registered backend is written to the extraction cache.
#![cfg(all(feature = "chunking-tokenizers", feature = "tokio-runtime"))]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tempfile::tempdir;
use xberg::core::config::{ExtractInput, ExtractionConfig};
use xberg::plugins::{Plugin, TokenizerBackend, register_tokenizer_backend, unregister_tokenizer_backend};
use xberg::{ChunkSizing, ChunkerType, ChunkingConfig, Result};

const BACKEND: &str = "tokenizer-failure-cache-backend";

/// Passes the registration probe (single characters count 1), then counts zero while `failing`.
struct SwitchableTokenizer {
    failing: Arc<AtomicBool>,
}

impl Plugin for SwitchableTokenizer {
    fn name(&self) -> &str {
        BACKEND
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

#[allow(unsafe_code)]
fn set_env(key: &str, value: &str) {
    unsafe {
        std::env::set_var(key, value);
    }
}

#[tokio::test]
async fn a_result_chunked_while_the_tokenizer_failed_is_not_served_from_the_cache() {
    let temp = tempdir().expect("temp dir");
    set_env(
        "XBERG_CACHE_DIR",
        temp.path().join("cache").to_str().expect("utf-8 path"),
    );
    let source = temp.path().join("document.txt");
    std::fs::write(&source, "alpha bravo charlie delta echo foxtrot golf hotel").expect("write document");

    let failing = Arc::new(AtomicBool::new(true));
    register_tokenizer_backend(Arc::new(SwitchableTokenizer {
        failing: failing.clone(),
    }))
    .unwrap();

    let config = ExtractionConfig {
        use_cache: true,
        chunking: Some(ChunkingConfig {
            max_size: 20,
            overlap: 0,
            chunker_type: ChunkerType::Text,
            sizing: ChunkSizing::Tokenizer {
                model: BACKEND.to_string(),
                cache_dir: None,
            },
            ..Default::default()
        }),
        ..Default::default()
    };
    let extract = || async {
        xberg::extract(ExtractInput::from_uri(source.to_string_lossy()), &config)
            .await
            .expect("extraction succeeds")
            .results
            .remove(0)
    };

    let degraded = extract().await;
    assert!(
        degraded.processing_warnings.iter().any(|w| w.source == "chunking"),
        "{:?}",
        degraded.processing_warnings
    );
    assert!(
        degraded
            .chunks
            .as_ref()
            .unwrap()
            .iter()
            .all(|c| c.metadata.token_count.is_none())
    );

    failing.store(false, Ordering::SeqCst);
    let healed = extract().await;
    unregister_tokenizer_backend(BACKEND).unwrap();
    let cache_root = temp.path().join("cache").join("extraction");
    let entries = || {
        std::fs::read_dir(&cache_root).map_or(0, |entries| {
            entries
                .filter(|entry| {
                    entry
                        .as_ref()
                        .unwrap()
                        .path()
                        .extension()
                        .is_some_and(|extension| extension == "msgpack")
                })
                .count()
        })
    };
    assert_eq!(entries(), 0);
    // The control: the same file without the backend is written where `entries` looks.
    let plain = ExtractionConfig {
        use_cache: true,
        ..Default::default()
    };
    xberg::extract(ExtractInput::from_uri(source.to_string_lossy()), &plain)
        .await
        .expect("extraction succeeds");
    assert_eq!(entries(), 1);

    assert!(
        healed.processing_warnings.iter().all(|w| w.source != "chunking"),
        "the degraded result was served from the cache: {:?}",
        healed.processing_warnings
    );
    assert!(
        healed
            .chunks
            .as_ref()
            .unwrap()
            .iter()
            .all(|c| c.metadata.token_count.is_some())
    );
}
