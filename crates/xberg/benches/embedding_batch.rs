//! One embedding batch through a registered stub backend: dispatch, shape validation and
//! normalization, with no model to download or run.

use std::hint::black_box;
use std::sync::Arc;

use async_trait::async_trait;
use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use xberg::core::config::{EmbeddingConfig, EmbeddingModelType};
use xberg::plugins::{EmbeddingBackend, Plugin, register_embedding_backend, unregister_embedding_backend};

const BACKEND: &str = "bench-embedder";
const BATCH_SIZE: usize = 32;
const DIMENSIONS: usize = 768;

struct StubEmbedder;

impl Plugin for StubEmbedder {
    fn name(&self) -> &str {
        BACKEND
    }
}

#[async_trait]
impl EmbeddingBackend for StubEmbedder {
    fn dimensions(&self) -> usize {
        DIMENSIONS
    }

    async fn embed(&self, texts: Vec<String>) -> xberg::Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|_| vec![1.0; DIMENSIONS]).collect())
    }
}

fn bench_embedding_batch(criterion: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("benchmark runtime");
    register_embedding_backend(Arc::new(StubEmbedder)).expect("register the stub backend");
    let config = EmbeddingConfig {
        model: EmbeddingModelType::Plugin {
            name: BACKEND.to_string(),
        },
        ..Default::default()
    };
    let texts: Vec<String> = (0..BATCH_SIZE)
        .map(|index| format!("Chunk {index}: a sentence of the length a short chunk has."))
        .collect();
    let embed = |texts: Vec<String>| {
        runtime
            .block_on(xberg::embed_texts_async(texts, &config, xberg::EmbedRole::Document))
            .expect("embedding batch")
    };

    let probe = embed(texts.clone());
    assert_eq!(probe.len(), BATCH_SIZE);
    assert!(probe.iter().all(|vector| vector.len() == DIMENSIONS));

    let mut group = criterion.benchmark_group("embedding_batch");
    group.throughput(Throughput::Elements(BATCH_SIZE as u64));
    group.bench_function("plugin", |bencher| {
        bencher.iter_batched(|| texts.clone(), |batch| black_box(embed(batch)), BatchSize::SmallInput);
    });
    group.finish();

    unregister_embedding_backend(BACKEND).expect("unregister the stub backend");
}

criterion_group!(benches, bench_embedding_batch);
criterion_main!(benches);
