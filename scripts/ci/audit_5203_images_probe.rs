// Scratch-only probe. The caller captures its private JSON output in memory.
use std::io::Read;

#[tokio::main]
async fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        std::process::exit(1);
    }
    let Ok(path) = serde_json::from_str::<String>(&input) else {
        std::process::exit(1);
    };
    let Ok(config) = serde_json::from_str::<xberg::ExtractionConfig>(include_str!(
        "../../../../scripts/ci/corpus-baseline/config.json"
    )) else {
        std::process::exit(1);
    };
    let Ok(meta) = std::fs::metadata(&path) else {
        std::process::exit(1);
    };
    if meta.len() > 128 * 1024 * 1024 {
        std::process::exit(1);
    }
    let Ok(data) = std::fs::read(path) else {
        std::process::exit(1);
    };
    let Some(result) = xberg::extractors::email::audit_5203_images(&data, &config).await else {
        std::process::exit(1);
    };
    println!("{}", result);
}
