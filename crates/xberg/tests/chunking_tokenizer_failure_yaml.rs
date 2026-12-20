//! A failing tokenizer backend degrades YAML chunking (warning, no token counts); it must not
//! drop the chunks the way the strict public `chunk_text` error would.
#![cfg(all(feature = "chunking-tokenizers", feature = "tokio-runtime"))]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tempfile::tempdir;
use xberg::core::config::{ExtractInput, ExtractionConfig};
use xberg::plugins::{Plugin, TokenizerBackend, register_tokenizer_backend, unregister_tokenizer_backend};
use xberg::{ChunkSizing, ChunkerType, ChunkingConfig, Result};

const BACKEND: &str = "tokenizer-failure-yaml-backend";

struct FailingAfterProbe {
    failing: Arc<AtomicBool>,
}

impl Plugin for FailingAfterProbe {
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

impl TokenizerBackend for FailingAfterProbe {
    fn count_tokens(&self, text: &str) -> usize {
        if text.chars().count() > 1 && self.failing.load(Ordering::SeqCst) {
            0
        } else {
            text.split_whitespace().count().max(1)
        }
    }
}

async fn chunked_yaml(body: &str) -> xberg::ExtractedDocument {
    let temp = tempdir().expect("temp dir");
    let source = temp.path().join("document.yaml");
    std::fs::write(&source, body).expect("write document");
    let config = ExtractionConfig {
        use_cache: false,
        chunking: Some(ChunkingConfig {
            max_characters: 20,
            overlap: 0,
            chunker_type: ChunkerType::Yaml,
            sizing: ChunkSizing::Tokenizer {
                model: BACKEND.to_string(),
                cache_dir: None,
            },
            ..Default::default()
        }),
        ..Default::default()
    };
    xberg::extract(ExtractInput::from_uri(source.to_string_lossy()), &config)
        .await
        .expect("extraction succeeds")
        .results
        .remove(0)
}

#[tokio::test]
async fn yaml_chunks_survive_a_failing_tokenizer_backend() {
    register_tokenizer_backend(Arc::new(FailingAfterProbe {
        failing: Arc::new(AtomicBool::new(true)),
    }))
    .unwrap();

    // An oversized section reaches the text sub-chunker; a scalar document reaches the fallback.
    let section = chunked_yaml("title: alpha bravo charlie delta echo foxtrot\n").await;
    let scalar = chunked_yaml("alpha bravo charlie delta echo foxtrot golf hotel\n").await;
    unregister_tokenizer_backend(BACKEND).unwrap();

    for (name, result) in [("section", section), ("scalar", scalar)] {
        let chunks = result
            .chunks
            .as_ref()
            .unwrap_or_else(|| panic!("{name}: chunks dropped"));
        assert!(!chunks.is_empty(), "{name}");
        assert!(chunks.iter().all(|c| c.metadata.token_count.is_none()), "{name}");
        assert!(
            result.processing_warnings.iter().any(|w| w.source == "chunking"),
            "{name}: {:?}",
            result.processing_warnings
        );
    }
}
