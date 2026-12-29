//! Length-ordered batching against input-order batching: same vectors, and the time each takes.
//!
//! ```text
//! cargo test -p xberg --release --features embeddings,ort-bundled --test embedding_length_order -- --ignored --nocapture
//! ```

#![allow(clippy::print_stderr)] // ~keep: the measurement is what this test reports
#![cfg(feature = "embeddings")]

use std::time::{Duration, Instant};

use xberg::core::config::{EmbeddingConfig, EmbeddingModelType};

const BATCH_SIZE: usize = 32;
const TEXTS: usize = 8 * BATCH_SIZE;
/// Word counts from a heading to a full chunk, so that a batch in input order mixes them.
const WORDS: [usize; 8] = [4, 180, 12, 350, 40, 8, 90, 25];
const ROUNDS: usize = 3;

fn corpus() -> Vec<String> {
    (0..TEXTS)
        .map(|index| {
            (0..WORDS[index % WORDS.len()])
                .map(|word| format!("term{}", index + word))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn embed(texts: &[String], config: &EmbeddingConfig) -> Vec<Vec<f32>> {
    xberg::embed_texts(texts, config, xberg::EmbedRole::Raw).expect("embedding requires the model and ONNX Runtime")
}

#[test]
#[ignore = "benchmark: downloads a ~440MB ONNX model and requires ONNX Runtime; run with --release --ignored"]
fn length_ordered_batching_matches_input_order() {
    let config = EmbeddingConfig {
        model: EmbeddingModelType::Preset {
            name: "balanced".to_string(),
        },
        batch_size: BATCH_SIZE,
        embed_timeout_secs: 0,
        ..Default::default()
    };
    let texts = corpus();
    embed(&texts[..BATCH_SIZE], &config);

    let mut input_order = Duration::MAX;
    let mut length_order = Duration::MAX;
    for _ in 0..ROUNDS {
        // A call that fits in one batch runs its texts as given. ~keep
        let start = Instant::now();
        let expected: Vec<Vec<f32>> = texts
            .chunks(BATCH_SIZE)
            .flat_map(|batch| embed(batch, &config))
            .collect();
        input_order = input_order.min(start.elapsed());

        let start = Instant::now();
        let actual = embed(&texts, &config);
        length_order = length_order.min(start.elapsed());

        assert_eq!(actual.len(), TEXTS);
        assert_eq!(expected.len(), TEXTS);
        for (index, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
            assert_eq!(actual.len(), expected.len());
            let difference = actual
                .iter()
                .zip(expected)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0_f32, f32::max);
            assert!(difference <= 1e-5, "text {index} differs by {difference}");
        }
    }

    let gain = 100.0 * (1.0 - length_order.as_secs_f64() / input_order.as_secs_f64());
    eprintln!("input order {input_order:?}, length order {length_order:?}, gain {gain:.1}%");
}
