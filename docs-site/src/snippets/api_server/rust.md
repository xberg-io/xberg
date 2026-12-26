```rust title="Rust"
use xberg::{ExtractionConfig, ServerConfig, api::serve};

#[tokio::main]
async fn main() -> xberg::Result<()> {
    let config = ExtractionConfig::discover()?.unwrap_or_default();
    let mut server = ServerConfig::default();
    server.host = "0.0.0.0".to_string();
    // Reads XBERG_API_TOKEN, which a non-loopback host requires, and the other XBERG_* settings.
    server.apply_env_overrides()?;
    serve(config, server).await?;
    Ok(())
}

```
