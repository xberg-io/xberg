//! HEIC, HEIF and AVIF bytes through the public extraction API (`xberg::extract`), under
//! `SecurityLimits` small enough that the pre-decode budget and heifer's pixel cap both apply:
//! every input must return `Ok` or `Err`, never panic, hang or allocate past the budget.
//!
//! ```sh
//! cd crates/xberg/fuzz
//! mkdir -p corpus/heif_extract && cp ../../../test_documents/images/{test.heic,test.heif,alpha.heif,test.avif} corpus/heif_extract/
//! cargo +nightly fuzz run heif_extract corpus/heif_extract -- -rss_limit_mb=2048 -timeout=30
//! ```
#![no_main]

use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use xberg::{ExtractInput, ExtractionConfig, SecurityLimits, extract};

static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
});

static CONFIG: LazyLock<ExtractionConfig> = LazyLock::new(|| ExtractionConfig {
    ocr_mode: xberg::OcrMode::Disabled,
    security_limits: Some(SecurityLimits {
        // Under the 100 MB default, yet enough for the 2048×1440 seeds (about 36 MB of live image
        // bytes): larger files fail at the pre-decode budget, before their pixels are decoded.
        max_content_size: 48 << 20,
        ..SecurityLimits::default()
    }),
    ..ExtractionConfig::default()
});

fuzz_target!(|data: &[u8]| {
    // The image extractor tells HEIC, HEIF and AVIF apart from the bytes, whatever the MIME type.
    let input = ExtractInput::from_bytes(data.to_vec(), "image/heic", None);
    let _ = RUNTIME.block_on(extract(input, &CONFIG));
});
