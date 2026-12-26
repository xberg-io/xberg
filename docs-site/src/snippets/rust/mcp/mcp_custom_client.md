```rust title="Rust"
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Lines, Write};
use std::process::{ChildStdout, Command, Stdio};

/// Reads until the response to request `id` arrives, skipping notifications.
fn result_of(lines: &mut Lines<BufReader<ChildStdout>>, id: u64) -> Result<Value, Box<dyn std::error::Error>> {
    for line in lines {
        let message: Value = serde_json::from_str(&line?)?;
        if message["id"] == id {
            if let Some(error) = message.get("error") {
                return Err(error.to_string().into());
            }
            return Ok(message["result"].clone());
        }
    }
    Err("the server closed the connection".into())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut child = Command::new("xberg")
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("Failed to open stdin")?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("Failed to open stdout")?).lines();

    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "xberg-example", "version": "1.0.0" }
        }
    });
    writeln!(stdin, "{initialize}")?;
    result_of(&mut lines, 1)?;

    writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
    )?;
    let call = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "extract",
            "arguments": { "input": { "kind": "uri", "uri": "document.pdf" } }
        }
    });
    writeln!(stdin, "{call}")?;
    let result = result_of(&mut lines, 2)?;

    // The text block holds the extraction result as JSON.
    let text = result["content"][0]["text"]
        .as_str()
        .ok_or("The tool returned no text")?;
    println!("{text}");

    drop(stdin);
    child.wait()?;
    Ok(())
}
```
