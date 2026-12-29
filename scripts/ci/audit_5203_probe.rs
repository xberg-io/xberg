// Scratch-only CLI-package probe. Input is private JSON on stdin.
use std::io::Read;

#[tokio::main]
async fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        std::process::exit(1);
    }
    let Ok(paths) = serde_json::from_str::<Vec<String>>(&input) else {
        std::process::exit(1);
    };
    let Ok(config) = serde_json::from_str::<xberg::ExtractionConfig>(include_str!(
        "../../../../scripts/ci/corpus-baseline/config.json"
    )) else {
        std::process::exit(1);
    };
    let mut total = [0u64; 22];
    for path in paths {
        let Ok(data) = std::fs::read(path) else {
            std::process::exit(1);
        };
        let counts = xberg::extractors::email::audit_5203_stages(&data, &config).await;
        for (sum, count) in total.iter_mut().zip(counts) {
            *sum = sum.saturating_add(count);
        }
    }
    println!("{}", serde_json::to_string(&total).unwrap_or_default());
}
