//! The async pipeline chunks once for the result: first-pass chunk edits survive and chunk
//! vectors are computed once (#3878).

use super::*;
use crate::plugins::{Plugin, PostProcessor, ProcessingStage};
use crate::types::ClassificationLabel;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use async_trait::async_trait;
use serial_test::serial;
use std::sync::Arc;
#[cfg(feature = "embeddings")]
use std::sync::atomic::{AtomicUsize, Ordering};

const TEXT_UNIT: &str = "chunk me please. ";

struct ChunkEditor {
    name: &'static str,
    translate: bool,
    rewrite_content: bool,
}

impl Plugin for ChunkEditor {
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

#[async_trait]
impl PostProcessor for ChunkEditor {
    async fn process(&self, result: &mut ExtractedDocument, _config: &ExtractionConfig) -> Result<()> {
        if self.rewrite_content {
            result
                .content
                .push_str(" and a closing sentence that moves the last chunk");
        }
        for chunk in result.chunks.iter_mut().flatten() {
            if self.translate {
                chunk.content = format!("[de] {}", chunk.content);
            } else {
                chunk.metadata.classifications.push(ClassificationLabel {
                    label: "appointment".to_string(),
                    confidence: Some(0.9),
                });
            }
        }
        Ok(())
    }

    fn processing_stage(&self) -> ProcessingStage {
        ProcessingStage::Middle
    }
}

fn long_doc() -> InternalDocument {
    let mut doc = InternalDocument::new("plain");
    doc.mime_type = "text/plain".to_string();
    doc.push_element(InternalElement::text(ElementKind::Paragraph, TEXT_UNIT.repeat(40), 0));
    doc
}

fn chunking_config() -> ExtractionConfig {
    ExtractionConfig {
        chunking: Some(crate::ChunkingConfig {
            max_characters: 80,
            overlap: 0,
            trim: true,
            chunker_type: crate::ChunkerType::Text,
            ..Default::default()
        }),
        ..Default::default()
    }
}

async fn run_with_processor(processor: ChunkEditor, config: &ExtractionConfig) -> ExtractedDocument {
    let name = processor.name;
    let registry = crate::plugins::registry::get_post_processor_registry();
    registry.write().register(Arc::new(processor)).unwrap();
    clear_processor_cache().unwrap();

    let result = run_pipeline(long_doc(), config).await;

    registry.write().remove(name).unwrap();
    clear_processor_cache().unwrap();
    result.unwrap()
}

#[tokio::test]
#[serial]
async fn middle_stage_chunk_classifications_reach_the_result() {
    let result = run_with_processor(
        ChunkEditor {
            name: "chunk-once-classifier",
            translate: false,
            rewrite_content: false,
        },
        &chunking_config(),
    )
    .await;

    let chunks = result.chunks.expect("chunking is configured");
    assert!(chunks.len() > 1, "fixture must produce several chunks");
    for chunk in &chunks {
        assert_eq!(
            chunk.metadata.classifications.len(),
            1,
            "chunk {}",
            chunk.metadata.chunk_index
        );
    }
}

#[tokio::test]
#[serial]
async fn middle_stage_chunk_text_edits_reach_the_result() {
    let result = run_with_processor(
        ChunkEditor {
            name: "chunk-once-translator",
            translate: true,
            rewrite_content: false,
        },
        &chunking_config(),
    )
    .await;

    let chunks = result.chunks.expect("chunking is configured");
    assert!(chunks.len() > 1, "fixture must produce several chunks");
    assert!(chunks.iter().all(|chunk| chunk.content.starts_with("[de] ")));
}

#[tokio::test]
#[serial]
async fn classifications_follow_their_text_when_content_changes_after_the_first_pass() {
    let result = run_with_processor(
        ChunkEditor {
            name: "chunk-once-rewriter",
            translate: false,
            rewrite_content: true,
        },
        &chunking_config(),
    )
    .await;

    let chunks = result.chunks.expect("chunking is configured");
    assert!(chunks.iter().any(|chunk| chunk.content.contains("closing sentence")));
    let (_appended, original) = chunks.split_last().expect("chunks exist");
    assert!(!original.is_empty());
    for chunk in original {
        assert_eq!(
            chunk.metadata.classifications.len(),
            1,
            "chunk {}",
            chunk.metadata.chunk_index
        );
    }
}

#[cfg(feature = "embeddings")]
mod vector_count {
    use super::*;
    use crate::plugins::EmbeddingBackend;
    use crate::plugins::embedding::{register_embedding_backend, unregister_embedding_backend};

    static EMBEDDED_TEXTS: AtomicUsize = AtomicUsize::new(0);

    struct CountingBackend;

    impl Plugin for CountingBackend {
        fn name(&self) -> &str {
            "chunk-once-counting"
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

    #[async_trait]
    impl EmbeddingBackend for CountingBackend {
        fn dimensions(&self) -> usize {
            3
        }
        async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
            EMBEDDED_TEXTS.fetch_add(texts.len(), Ordering::SeqCst);
            Ok(texts.iter().map(|_| vec![0.5; 3]).collect())
        }
    }

    fn embedding_config() -> ExtractionConfig {
        let mut config = chunking_config();
        config.chunking.as_mut().unwrap().embedding = Some(crate::EmbeddingConfig {
            model: crate::EmbeddingModelType::Plugin {
                name: "chunk-once-counting".to_string(),
            },
            ..Default::default()
        });
        config
    }

    struct Registered;

    impl Drop for Registered {
        fn drop(&mut self) {
            let _ = unregister_embedding_backend("chunk-once-counting");
        }
    }

    async fn embedded_texts_and_chunks(with_processor: bool) -> (usize, ExtractedDocument) {
        let _ = unregister_embedding_backend("chunk-once-counting");
        register_embedding_backend(Arc::new(CountingBackend)).unwrap();
        let _registered = Registered;
        EMBEDDED_TEXTS.store(0, Ordering::SeqCst);
        let config = embedding_config();
        let result = if with_processor {
            run_with_processor(
                ChunkEditor {
                    name: "chunk-once-vector-classifier",
                    translate: false,
                    rewrite_content: false,
                },
                &config,
            )
            .await
        } else {
            run_pipeline(long_doc(), &config).await.unwrap()
        };
        let count = EMBEDDED_TEXTS.load(Ordering::SeqCst);
        (count, result)
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial]
    async fn chunk_vectors_are_computed_once_with_a_chunk_processor() {
        let (count, result) = embedded_texts_and_chunks(true).await;
        let chunks = result.chunks.expect("chunking is configured");
        assert!(chunks.iter().all(|chunk| chunk.embedding.is_some()));
        assert_eq!(count, chunks.len(), "each chunk is embedded exactly once");
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial]
    async fn chunk_vectors_are_computed_once_without_a_chunk_processor() {
        let (count, result) = embedded_texts_and_chunks(false).await;
        let chunks = result.chunks.expect("chunking is configured");
        assert_eq!(count, chunks.len(), "each chunk is embedded exactly once");
    }
}
