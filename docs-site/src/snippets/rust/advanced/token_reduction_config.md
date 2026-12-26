```rust title="Rust"
use xberg::{ExtractionConfig, ReductionLevel, TokenReductionOptions};

let config = ExtractionConfig {
    token_reduction: Some(TokenReductionOptions {
        mode: ReductionLevel::Moderate,
        preserve_important_words: true,
    }),
    ..Default::default()
};
```
