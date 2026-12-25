```rust title="Rust"
use xberg::{EmbedRole, EmbeddingConfig, EmbeddingModelType, embed_texts};

fn main() -> xberg::Result<()> {
    let config = EmbeddingConfig {
        model: EmbeddingModelType::Preset { name: "balanced".to_string() },
        normalize: true,
        ..Default::default()
    };

    let texts = vec!["Hello, world!".to_string(), "Xberg is fast".to_string()];
    let embeddings = embed_texts(&texts, &config, EmbedRole::Document)?;

    assert_eq!(embeddings.len(), 2);
    assert_eq!(embeddings[0].len(), 768);
    Ok(())
}
```
