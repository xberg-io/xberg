//! Open a document and run the page readers over its first pages.
//!
//! Run from the repository root:
//!
//! ```sh
//! cargo +nightly fuzz run --fuzz-dir crates/xberg-native-pdf/fuzz open_and_extract
//! ```

#![no_main]

use libfuzzer_sys::fuzz_target;
use xberg_native_pdf::{PdfDocument, ResourceLimits};

fuzz_target!(|data: &[u8]| {
    // Lowered so that one input cannot spend the fuzzer's memory or time budget. ~keep
    let limits = ResourceLimits::default()
        .with_max_decompressed_size(16 << 20)
        .with_max_image_bytes(16 << 20)
        .with_max_operators(100_000);
    let Ok(document) = PdfDocument::from_bytes_with_limits(data.to_vec(), limits) else {
        return;
    };
    let _ = document.get_outline();
    let Ok(pages) = document.page_count() else {
        return;
    };
    for page in 0..pages.min(4) {
        let _ = document.extract_text(page);
        let _ = document.extract_spans(page);
        let _ = document.extract_paths(page);
        let _ = document.extract_images(page);
        let _ = document.get_annotations(page);
    }
});
