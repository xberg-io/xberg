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
    run_doc_with_processor(long_doc(), processor, config).await
}

async fn run_doc_with_processor(
    doc: InternalDocument,
    processor: ChunkEditor,
    config: &ExtractionConfig,
) -> ExtractedDocument {
    let name = processor.name;
    let registry = crate::plugins::registry::get_post_processor_registry();
    registry.write().register(Arc::new(processor)).unwrap();
    clear_processor_cache().unwrap();

    let result = run_pipeline(doc, config).await;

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

    fn assert_each_chunk_embedded_once(count: usize, result: ExtractedDocument) {
        let chunks = result.chunks.expect("chunking is configured");
        assert!(chunks.len() > 1, "the document must be split");
        assert!(chunks.iter().all(|chunk| chunk.embedding.is_some()));
        assert_eq!(count, chunks.len(), "each chunk is embedded exactly once");
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial]
    async fn chunk_vectors_are_computed_once_with_a_chunk_processor() {
        let (count, result) = embedded_texts_and_chunks(true).await;
        assert_each_chunk_embedded_once(count, result);
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial]
    async fn chunk_vectors_are_computed_once_without_a_chunk_processor() {
        let (count, result) = embedded_texts_and_chunks(false).await;
        assert_each_chunk_embedded_once(count, result);
    }

    /// Code chunks come from tree-sitter and are attached on a path of their own. With the semantic
    /// chunker configured both passes attach dense vectors, and the second takes them from the first.
    #[cfg(feature = "tree-sitter")]
    #[tokio::test(flavor = "multi_thread")]
    #[serial]
    async fn code_chunk_vectors_are_reused_across_both_chunking_passes() {
        use crate::types::metadata::{CodeChunkInfo, CodeMetadata, FormatMetadata};

        let functions = ["fn one() {}", "fn two() {}"];
        let mut doc = InternalDocument::new("code");
        doc.mime_type = "text/x-source-code".to_string();
        doc.push_element(InternalElement::text(ElementKind::Paragraph, functions.join("\n"), 0));
        doc.metadata.format = Some(FormatMetadata::Code(CodeMetadata {
            chunks: functions
                .iter()
                .enumerate()
                .map(|(index, text)| CodeChunkInfo {
                    text: text.to_string(),
                    context_path: Vec::new(),
                    node_types: vec!["function_item".to_string()],
                    byte_start: index * 12,
                    byte_end: index * 12 + text.len(),
                })
                .collect(),
            data: None,
        }));
        let mut config = embedding_config();
        let chunking = config.chunking.as_mut().unwrap();
        chunking.chunker_type = crate::ChunkerType::Semantic;
        chunking.embedding.as_mut().unwrap().normalize = false;

        let _ = unregister_embedding_backend("chunk-once-counting");
        register_embedding_backend(Arc::new(CountingBackend)).unwrap();
        let _registered = Registered;
        EMBEDDED_TEXTS.store(0, Ordering::SeqCst);
        let processor = ChunkEditor {
            name: "chunk-once-code-classifier",
            translate: false,
            rewrite_content: false,
        };
        let result = run_doc_with_processor(doc, processor, &config).await;

        let chunks = result.chunks.expect("chunking is configured");
        let texts: Vec<&str> = chunks.iter().map(|chunk| chunk.content.as_str()).collect();
        assert_eq!(texts, functions);
        assert!(chunks.iter().all(|chunk| chunk.embedding == Some(vec![0.5; 3])));
        assert_eq!(
            EMBEDDED_TEXTS.load(Ordering::SeqCst),
            2,
            "each code chunk is embedded exactly once"
        );
    }

    static SENT_TEXTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    /// Records every text it is asked to embed; the vector follows the text's topic, so
    /// the semantic chunker splits where the topic changes.
    struct TopicBackend;

    fn topic_vector(text: &str) -> Vec<f32> {
        let chars = text.len() as f32;
        if text.contains("solar") {
            vec![1.0, chars * 0.0001, 0.0]
        } else {
            vec![0.0, chars * 0.0001, 1.0]
        }
    }

    impl Plugin for TopicBackend {
        fn name(&self) -> &str {
            "chunk-once-topic"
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
    impl EmbeddingBackend for TopicBackend {
        fn dimensions(&self) -> usize {
            3
        }
        async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
            SENT_TEXTS.lock().unwrap().extend(texts.iter().cloned());
            Ok(texts.iter().map(|text| topic_vector(text)).collect())
        }
    }

    struct TopicRegistered;

    impl Drop for TopicRegistered {
        fn drop(&mut self) {
            let _ = unregister_embedding_backend("chunk-once-topic");
        }
    }

    /// Three segments: two on one topic, which merge into one chunk, and one on another,
    /// which is a chunk of its own.
    fn two_topic_doc() -> InternalDocument {
        let mut doc = InternalDocument::new("plain");
        doc.mime_type = "text/plain".to_string();
        for sentence in [
            "The solar farm feeds the northern grid. ",
            "Every solar panel is cleaned each spring. ",
            "A qubit keeps its phase for a short time. ",
        ] {
            let paragraph = sentence.repeat(4).trim_end().to_string();
            doc.push_element(InternalElement::text(ElementKind::Paragraph, paragraph, 0));
        }
        doc
    }

    async fn semantic_sent_texts(with_processor: bool) -> (Vec<String>, ExtractedDocument) {
        let _ = unregister_embedding_backend("chunk-once-topic");
        register_embedding_backend(Arc::new(TopicBackend)).unwrap();
        let _registered = TopicRegistered;
        SENT_TEXTS.lock().unwrap().clear();
        let mut config = embedding_config();
        let chunking = config.chunking.as_mut().unwrap();
        chunking.chunker_type = crate::ChunkerType::Semantic;
        chunking.max_characters = 1000;
        chunking.embedding.as_mut().unwrap().model = crate::EmbeddingModelType::Plugin {
            name: "chunk-once-topic".to_string(),
        };
        chunking.embedding.as_mut().unwrap().normalize = false;

        let result = if with_processor {
            let processor = ChunkEditor {
                name: "chunk-once-semantic-classifier",
                translate: false,
                rewrite_content: false,
            };
            let registry = crate::plugins::registry::get_post_processor_registry();
            registry.write().register(Arc::new(processor)).unwrap();
            clear_processor_cache().unwrap();
            let result = run_pipeline(two_topic_doc(), &config).await;
            registry.write().remove("chunk-once-semantic-classifier").unwrap();
            clear_processor_cache().unwrap();
            result.unwrap()
        } else {
            run_pipeline(two_topic_doc(), &config).await.unwrap()
        };
        let sent = SENT_TEXTS.lock().unwrap().clone();
        (sent, result)
    }

    fn assert_each_text_sent_once(sent: &[String], result: &ExtractedDocument) {
        let chunks = result.chunks.as_deref().expect("chunking is configured");
        assert_eq!(
            chunks.len(),
            2,
            "fixture must produce a merged and a single-segment chunk"
        );
        for chunk in chunks {
            assert_eq!(chunk.embedding, Some(topic_vector(&chunk.content)));
        }
        let distinct: std::collections::HashSet<&String> = sent.iter().collect();
        assert_eq!(distinct.len(), sent.len(), "a text was embedded twice: {sent:#?}");
        assert_eq!(sent.len(), 4, "three segments and the one merged chunk: {sent:#?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial]
    async fn semantic_chunks_reuse_segment_vectors() {
        let (sent, result) = semantic_sent_texts(false).await;
        assert_each_text_sent_once(&sent, &result);
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial]
    async fn semantic_vectors_are_reused_across_both_chunking_passes() {
        let (sent, result) = semantic_sent_texts(true).await;
        assert_each_text_sent_once(&sent, &result);
    }
}
