#![cfg(all(
    feature = "ocr",
    feature = "bundle-tessdata-eng",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

mod helpers;

use std::collections::BTreeMap;
use std::path::PathBuf;
use xberg::types::ExtractionMethod;
use xberg::{ExtractionConfig, OcrConfig};

fn characters(text: &str) -> BTreeMap<char, usize> {
    let mut counts = BTreeMap::new();
    for character in text.chars().filter(|character| character.is_alphanumeric()) {
        *counts.entry(character).or_default() += 1;
    }
    counts
}

#[test]
fn pinned_meiji_pages_report_multiset_character_counts() {
    let root = PathBuf::from(std::env::var_os("PROOF6235_CORPUS").expect("pinned corpus root"));
    for case in ["05", "15"] {
        let stem = format!("ndl_meiji_vertical_{case}");
        let bytes = std::fs::read(root.join(format!("images/{stem}.jpg"))).expect("pinned image");
        let text = std::fs::read_to_string(root.join(format!("ground_truth/jpg/{stem}.txt")))
            .expect("pinned reference");
        let reference = characters(&text);
        for (profile, ocr) in [
            ("default", None),
            (
                "vertical",
                Some(OcrConfig {
                    language: vec!["jpn_vert".to_owned()],
                    ..Default::default()
                }),
            ),
        ] {
            let config = ExtractionConfig {
                use_cache: false,
                ocr,
                ..Default::default()
            };
            let document = helpers::extract_bytes_document_blocking(&bytes, "image/jpeg", &config)
                .expect("public OCR extraction");
            assert!(matches!(
                document.extraction_method,
                Some(ExtractionMethod::Ocr)
            ));
            let actual = characters(&document.content);
            let expected: usize = reference.values().sum();
            let produced: usize = actual.values().sum();
            let matched: usize = reference
                .iter()
                .map(|(key, count)| (*count).min(actual.get(key).copied().unwrap_or(0)))
                .sum();
            assert!(expected > 100 && produced > 100 && matched > 0);
            eprintln!(
                "proof6235 meiji case={case} profile={profile} expected={expected} produced={produced} matched={matched}"
            );
        }
    }
}
