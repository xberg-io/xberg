```rust title="Rust"
use xberg::{extract, ExtractionConfig, ExtractInput, TranslationConfig, LlmConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = ExtractionConfig {
        translation: Some(TranslationConfig {
            target_lang: "de".to_string(),
            source_lang: None,
            preserve_markup: false,
            max_segment_chars: TranslationConfig::default_max_segment_chars(),
            llm: LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            },
        }),
        ..Default::default()
    };
    let output = extract(ExtractInput::from_uri("contract.pdf"), &config).await?;
    if let Some(translation) = &output.results[0].translation {
        println!("{}", translation.content);
    }
    Ok(())
}
```
