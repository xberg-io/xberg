//! Render the first page of a document under a small canvas bound.

#![no_main]

use libfuzzer_sys::fuzz_target;
use xberg_native_pdf::rendering::{FontSource, RenderOptions, render_page};
use xberg_native_pdf::{PdfDocument, ResourceLimits};

fuzz_target!(|data: &[u8]| {
    let limits = ResourceLimits::default()
        .with_max_decompressed_size(16 << 20)
        .with_max_image_bytes(16 << 20)
        .with_max_operators(100_000)
        .with_max_canvas_edge(4_096)
        .with_max_canvas_pixels(4_000_000);
    let Ok(document) = PdfDocument::from_bytes_with_limits(data.to_vec(), limits) else {
        return;
    };
    let mut options = RenderOptions::with_dpi(72);
    // Installed fonts differ between machines, so a finding would not reproduce. ~keep
    options.font_source = FontSource::BundledOnly;
    let _ = render_page(&document, 0, &options);
});
