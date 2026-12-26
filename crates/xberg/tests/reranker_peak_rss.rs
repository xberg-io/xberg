//! Peak-RSS probe for the generative (causal-LM) reranker head, whose `[batch, seq, vocab]`
//! logits dominate memory.
//!
//! Ignored by default: it needs the `qwen3-reranker-0.6b` weights and is only meaningful as a
//! release build in its own process. It asserts the run happened; read the peak from the OS:
//!
//! ```sh
//! cargo test --release -p xberg --features reranker,reranker-presets --test reranker_peak_rss --no-run
//! /usr/bin/time -l <printed test binary> --ignored --exact qwen3_reranker_32_documents_of_512_tokens
//! ```
//!
//! Set `XBERG_HF_CACHE_DIR` to reuse a model cache. Use `/usr/bin/time -v` on Linux.

#![allow(clippy::print_stdout)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![cfg(all(feature = "reranker", feature = "reranker-presets"))]

use std::path::PathBuf;

use xberg::core::config::RerankerModelType;
use xberg::{RerankerConfig, get_reranker_preset};

const DOCUMENT_COUNT: usize = 32;
const MAX_TOKENS: usize = 512;

#[test]
#[ignore = "needs model weights; run alone in release under /usr/bin/time to read peak RSS"]
fn qwen3_reranker_32_documents_of_512_tokens() {
    let preset = get_reranker_preset("qwen3-reranker-0.6b").expect("preset must exist");
    assert_eq!(
        preset.max_length, MAX_TOKENS,
        "the preset must still cut documents at {MAX_TOKENS} tokens"
    );
    let config = RerankerConfig {
        model: RerankerModelType::Preset {
            name: preset.name.clone(),
        },
        batch_size: DOCUMENT_COUNT,
        cache_dir: std::env::var("XBERG_HF_CACHE_DIR").ok().map(PathBuf::from),
        ..Default::default()
    };
    // At least one token per word, so every document is cut at `MAX_TOKENS` and every row of the
    // batch has the same, known width. ~keep
    let documents: Vec<String> = (0..DOCUMENT_COUNT)
        .map(|document| format!("Document {document} is about invoices. ").repeat(MAX_TOKENS / 4))
        .collect();

    let results =
        xberg::rerank("How are invoices processed?".to_string(), &documents, &config).expect("reranking must succeed");

    assert_eq!(results.len(), DOCUMENT_COUNT);
    assert!(results.iter().all(|result| (0.0..=1.0).contains(&result.score)));
    println!("reranked {} documents at {MAX_TOKENS} tokens", results.len());
}
