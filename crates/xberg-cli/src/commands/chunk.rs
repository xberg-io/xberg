//! Chunk command implementation.

use anyhow::{Context, Result};

use crate::{WireFormat, style};

/// Execute the chunk command: split text into chunks.
#[expect(
    clippy::print_stdout,
    reason = "chunk results are the command's stdout result output"
)]
pub fn chunk_command(text: String, config: xberg::ChunkingConfig, format: WireFormat) -> Result<()> {
    if text.is_empty() {
        anyhow::bail!("No text provided for chunking. Provide --text or pipe text via stdin.");
    }

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let chunks_vec = rt.block_on(async {
        let client = crate::commands::init_temporal_executor_async().await?;
        let cfg_json = serde_json::to_value(&config).context("Failed to serialize chunking config")?;
        client
            .chunk_text(text.clone(), cfg_json)
            .await
            .map_err(|e| anyhow::anyhow!("Temporal chunk workflow failed: {e}"))
    })?;
    let chunk_count = chunks_vec.len();

    match format {
        WireFormat::Json => {
            let output = serde_json::json!({
                "chunks": chunks_vec,
                "chunk_count": chunk_count,
                "config": {
                    "max_characters": config.max_characters,
                    "overlap": config.overlap,
                    "chunker_type": format!("{:?}", config.chunker_type),
                },
                "input_size_bytes": text.len(),
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&output).context("Failed to serialize chunks to JSON")?
            );
        }
        WireFormat::Toon => {
            let output = serde_json::json!({
                "chunks": chunks_vec,
                "chunk_count": chunk_count,
                "config": {
                    "max_characters": config.max_characters,
                    "overlap": config.overlap,
                    "chunker_type": format!("{:?}", config.chunker_type),
                },
                "input_size_bytes": text.len(),
            });
            println!(
                "{}",
                serde_toon::to_string(&output).context("Failed to serialize chunks to TOON")?
            );
        }
        WireFormat::Text => {
            for (i, chunk) in chunks_vec.iter().enumerate() {
                if chunks_vec.len() > 1 {
                    println!("{}", style::dim(&format!("--- chunk {} ---", i + 1)));
                }
                println!("{chunk}");
            }
        }
    }

    Ok(())
}
