//! A repeated extraction of the same bytes, answered by the engine's cache seam.

use std::collections::HashMap;
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use xberg::engine::Engine;
use xberg::engine::seams::{CacheBackend, CacheKey, ProgressEvent, ProgressSink};
use xberg::{ExtractInput, ExtractionConfig, ExtractionResult, OcrMode};

const PARAGRAPHS: usize = 1024;

#[derive(Default)]
struct MemoryCache(Mutex<HashMap<String, Bytes>>);

#[async_trait]
impl CacheBackend for MemoryCache {
    async fn get(&self, key: &CacheKey<'_>) -> xberg::Result<Option<Bytes>> {
        Ok(self.0.lock().expect("cache lock").get(key.digest).cloned())
    }

    async fn put(&self, key: &CacheKey<'_>, value: Vec<u8>, _ttl: Option<Duration>) {
        self.0
            .lock()
            .expect("cache lock")
            .insert(key.digest.to_string(), Bytes::from(value));
    }
}

#[derive(Default)]
struct HitCounter(AtomicUsize);

impl ProgressSink for HitCounter {
    fn emit(&self, event: ProgressEvent) {
        if event.stage == "extract_cache_hit" {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn bench_cache_hit(criterion: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("benchmark runtime");
    let hits = Arc::new(HitCounter::default());
    let engine = Engine::builder()
        .with_cache_backend(Arc::new(MemoryCache::default()))
        .with_progress_sink(hits.clone())
        .build();
    let config = ExtractionConfig {
        use_cache: true,
        enable_quality_processing: false,
        ocr_mode: OcrMode::Disabled,
        extraction_timeout_secs: 0,
        ..Default::default()
    };
    let content = "A paragraph of cached benchmark text.\n\n".repeat(PARAGRAPHS);
    let size = content.len() as u64;
    let input = ExtractInput::from_bytes(content.into_bytes(), "text/markdown", None);
    let extract = || -> ExtractionResult {
        runtime
            .block_on(engine.extract(input.clone(), &config, &Default::default()))
            .expect("benchmark extraction")
    };

    extract();
    assert_eq!(hits.0.load(Ordering::Relaxed), 0, "the first extraction must miss");
    extract();
    assert_eq!(hits.0.load(Ordering::Relaxed), 1, "the second extraction must hit");

    let mut group = criterion.benchmark_group("cache_hit");
    group.throughput(Throughput::Bytes(size));
    group.bench_function("markdown", |bencher| {
        bencher.iter(|| black_box(extract()));
    });
    group.finish();
}

criterion_group!(benches, bench_cache_hit);
criterion_main!(benches);
