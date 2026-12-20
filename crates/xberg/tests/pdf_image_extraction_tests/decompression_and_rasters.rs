//! Decompression-path, page-raster and OCR-only image extraction regressions.

use super::*;

/// Trace-span assertion for #985: `extract_images_with_data` must NOT be entered
/// when `extract_images` is false (the default).
///
/// This directly proves the decompression code path was skipped — complementing
/// `test_no_decompression_when_images_disabled` which only observes the output.
/// An event with target `xberg::pdf::native::images` and field
/// `event = "decompression_started"` is emitted at the top of
/// `extract_images_with_data`; absence of that event is structural proof the
/// function was not called.
#[test]
fn test_no_decompression_trace_when_images_disabled() {
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::{EnvFilter, layer::SubscriberExt as _};

    #[allow(clippy::type_complexity)]
    #[derive(Clone, Default)]
    struct EventCapture {
        events: Arc<Mutex<Vec<(String, Option<String>)>>>,
    }

    impl<S> tracing_subscriber::Layer<S> for EventCapture
    where
        S: tracing::Subscriber,
    {
        fn on_event(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
            let target = event.metadata().target().to_owned();

            if target != "xberg::pdf::native::images" {
                return;
            }

            struct FieldVisitor(Option<String>);
            impl tracing::field::Visit for FieldVisitor {
                fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                    if field.name() == "event" {
                        self.0 = Some(value.to_owned());
                    }
                }
                fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                    if field.name() == "event" {
                        self.0 = Some(format!("{value:?}"));
                    }
                }
            }

            let mut visitor = FieldVisitor(None);
            event.record(&mut visitor);

            self.events.lock().unwrap().push((target, visitor.0));
        }
    }

    let path = test_documents_dir().join("pdf/embedded_images_tables.pdf");
    assert!(path.exists(), "missing fixture: {}", path.display());

    let capture = EventCapture::default();
    let capture_clone = capture.clone();

    // Enable DEBUG so the tracing event would be visible if the function ran.
    let filter = EnvFilter::new("debug");
    let subscriber = tracing_subscriber::registry().with(filter).with(capture_clone);

    let result = tracing::subscriber::with_default(subscriber, || {
        let config = ExtractionConfig::default();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(extract_uri_document(&path, None, &config))
            .expect("extraction must succeed")
    });

    assert!(
        result.images.as_ref().is_none_or(|v| v.is_empty()),
        "images must be absent when extract_images=false"
    );

    let events = capture.events.lock().unwrap();
    let decompression_events: Vec<_> = events
        .iter()
        .filter(|(target, event_field)| {
            target == "xberg::pdf::native::images" && event_field.as_deref() == Some("decompression_started")
        })
        .collect();

    assert!(
        decompression_events.is_empty(),
        "extract_images_with_data must not be entered when extract_images=false; \
         got {} decompression_started event(s)",
        decompression_events.len()
    );
}

/// When `ocr_inline_images=true` and `extract_images=false`, images must still
/// be decompressed — `ocr_inline_images` forces entry into the extraction branch.
///
/// Before the fix for #985 this path was doubly dangerous: the unconditional
/// `extract_image_positions` call ran even when `extract_images=false`, and on
/// the native path the decompression was unbounded.  The OCR path was never
/// covered by a test, so a regression disabling decompression for
/// `ocr_inline_images=true` would be invisible.
// Gated on `ocr`, NOT on `ocr-pipeline`: `ocr = ["ocr-pipeline", ...]`, so the
// pipeline feature can be on with no backend registered, and this test then fails
// with `OCR backend 'tesseract' not registered` rather than being skipped. Without
// any gate it fails a step earlier, at config validation, on every `pdf`-only leg.
// Both reds read exactly like a real regression. ~keep
#[cfg(feature = "ocr")]
#[test]
fn test_ocr_inline_images_enters_decompression_path() {
    use xberg::PdfConfig;
    use xberg::core::config::ImageExtractionConfig;

    let path = test_documents_dir().join("pdf/embedded_images_tables.pdf");
    assert!(path.exists(), "missing fixture: {}", path.display());

    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        images: Some(ImageExtractionConfig {
            extract_images: false,
            ..Default::default()
        }),
        pdf_options: Some(PdfConfig {
            ocr_inline_images: true,
            ..Default::default()
        }),
        ..Default::default()
    };

    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt.block_on(extract_uri_document(&path, None, &config)).unwrap();

    let images = result.images.as_ref().expect(
        "result.images must be Some when ocr_inline_images=true, \
         even if extract_images=false — the extraction branch must be entered",
    );
    assert!(
        !images.is_empty(),
        "embedded_images_tables.pdf has embedded images; result.images must be non-empty \
         when ocr_inline_images=true forces entry into the decompression branch"
    );
}

/// Enabling `include_page_rasters` on a PDF with `force_ocr=true` must produce
/// `ImageKind::PageRaster` entries in `ExtractedDocument.images`.
///
/// Verifies:
/// - At least one `PageRaster` entry is present (per-page rendering ran).
/// - Every raster has `page_number = Some(N)` where N >= 1 (1-based assignment).
/// - Every raster has non-empty `data` (actual PNG bytes were captured).
/// - `image_index` values are unique across the full result set (reindex in
///   mod.rs:501-507 did not produce collisions).
/// - No `page_rasters` processing warning (Tesseract uses per-page path, not bypass).
#[cfg(feature = "ocr")]
#[test]
fn test_include_page_rasters_produces_rasters_on_force_ocr_pdf() {
    use xberg::core::config::{ImageExtractionConfig, OcrConfig};
    use xberg::types::ImageKind;

    let path = test_documents_dir().join("pdf/fake_memo.pdf");
    if !path.exists() {
        eprintln!("SKIP: test_documents/pdf/fake_memo.pdf not present");
        return;
    }

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        ocr_mode: xberg::OcrMode::Force,
        images: Some(ImageExtractionConfig {
            include_page_rasters: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let result = extract_uri_document_blocking(&path, None, &config).expect("force_ocr extraction must succeed");

    let images = result
        .images
        .as_ref()
        .expect("images must be Some when include_page_rasters=true");

    let rasters: Vec<_> = images
        .iter()
        .filter(|img| img.image_kind == Some(ImageKind::PageRaster))
        .collect();

    assert!(
        !rasters.is_empty(),
        "include_page_rasters=true must produce at least one PageRaster entry; \
         got {} total images but none with PageRaster kind",
        images.len()
    );

    for raster in &rasters {
        assert!(
            raster.page_number.is_some(),
            "PageRaster at image_index={} must have page_number set",
            raster.image_index
        );
        assert!(
            raster.page_number.unwrap() >= 1,
            "PageRaster page_number must be >= 1 (1-based), got {}",
            raster.page_number.unwrap()
        );
        assert!(
            !raster.data.is_empty(),
            "PageRaster at image_index={} must have non-empty PNG data",
            raster.image_index
        );
    }

    let mut seen = std::collections::HashSet::new();
    for img in images {
        assert!(
            seen.insert(img.image_index),
            "image_index {} appears more than once — reindex produced duplicates",
            img.image_index
        );
    }

    let raster_warnings: Vec<_> = result
        .processing_warnings
        .iter()
        .filter(|w| w.source.as_ref() == "page_rasters")
        .collect();
    assert!(
        raster_warnings.is_empty(),
        "no page_rasters warning expected for Tesseract per-page OCR; got: {:?}",
        raster_warnings.iter().map(|w| w.message.as_ref()).collect::<Vec<_>>()
    );
}

/// `include_page_rasters=false` (the default) must not produce any `PageRaster`
/// entries even when `force_ocr=true` triggers per-page rendering.
///
/// Regression guard: the raster capture is conditional on the config flag;
/// removing that condition would cause this to fail.
#[cfg(feature = "ocr")]
#[test]
fn test_include_page_rasters_false_does_not_capture_rasters() {
    use xberg::core::config::{ImageExtractionConfig, OcrConfig};
    use xberg::types::ImageKind;

    let path = test_documents_dir().join("pdf/fake_memo.pdf");
    if !path.exists() {
        eprintln!("SKIP: test_documents/pdf/fake_memo.pdf not present");
        return;
    }

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        ocr_mode: xberg::OcrMode::Force,
        images: Some(ImageExtractionConfig {
            include_page_rasters: false,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let result = extract_uri_document_blocking(&path, None, &config).expect("force_ocr extraction must succeed");

    let raster_count = result
        .images
        .as_ref()
        .map(|imgs| {
            imgs.iter()
                .filter(|i| i.image_kind == Some(ImageKind::PageRaster))
                .count()
        })
        .unwrap_or(0);

    assert_eq!(
        raster_count, 0,
        "include_page_rasters=false must not produce any PageRaster images; got {raster_count}"
    );
}

/// `force_ocr_pages` path through `extract_mixed_ocr_native` must also produce
/// `PageRaster` entries when `include_page_rasters=true`.
///
/// This exercises a different code path than `force_ocr=true`: the mixed-OCR
/// path in `extract_mixed_ocr_native` (ocr.rs) encodes only the selected pages,
/// not all pages. Verifies that the per-page raster capture in that path works
/// end-to-end and produces correctly numbered entries.
#[cfg(feature = "ocr")]
#[test]
fn test_include_page_rasters_on_force_ocr_pages_path() {
    use xberg::core::config::{ImageExtractionConfig, OcrConfig};
    use xberg::types::ImageKind;

    let path = test_documents_dir().join("pdf/fake_memo.pdf");
    if !path.exists() {
        eprintln!("SKIP: test_documents/pdf/fake_memo.pdf not present");
        return;
    }

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        ocr_mode: xberg::OcrMode::ForcePages { pages: vec![1] },
        images: Some(ImageExtractionConfig {
            include_page_rasters: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let result = extract_uri_document_blocking(&path, None, &config).expect("force_ocr_pages extraction must succeed");

    let images = result
        .images
        .as_ref()
        .expect("images must be Some when include_page_rasters=true");

    let rasters: Vec<_> = images
        .iter()
        .filter(|img| img.image_kind == Some(ImageKind::PageRaster))
        .collect();

    assert!(
        !rasters.is_empty(),
        "include_page_rasters=true on force_ocr_pages=[1] must produce at least one PageRaster; \
         got {} total images but none with PageRaster kind",
        images.len()
    );

    for raster in &rasters {
        assert_eq!(
            raster.page_number,
            Some(1),
            "force_ocr_pages=[1] rasters must all be page_number=1; got {:?}",
            raster.page_number
        );
        assert!(
            !raster.data.is_empty(),
            "PageRaster at image_index={} must have non-empty PNG data",
            raster.image_index
        );
    }

    let mut seen = std::collections::HashSet::new();
    for img in images {
        assert!(
            seen.insert(img.image_index),
            "image_index {} appears more than once — reindex produced duplicates",
            img.image_index
        );
    }
}

/// When `force_ocr_pages` contains only page numbers that are out of range (e.g.,
/// page 99 on a 1-page PDF), `extract_mixed_ocr_native` returns `None` for rasters
/// because `render_selected_pages_for_ocr` produces an empty list. This is NOT a
/// document-level bypass, so no `ProcessingWarning` with `source = "page_rasters"`
/// should be emitted even when `include_page_rasters=true`.
#[cfg(feature = "ocr")]
#[test]
fn test_include_page_rasters_no_warning_on_out_of_range_pages() {
    use xberg::core::config::{ImageExtractionConfig, OcrConfig};

    let path = test_documents_dir().join("pdf/fake_memo.pdf");
    if !path.exists() {
        eprintln!("SKIP: test_documents/pdf/fake_memo.pdf not present");
        return;
    }

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        ocr_mode: xberg::OcrMode::ForcePages { pages: vec![99] },
        images: Some(ImageExtractionConfig {
            include_page_rasters: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let result =
        extract_uri_document_blocking(&path, None, &config).expect("out-of-range force_ocr_pages must not error");

    let raster_warning = result
        .processing_warnings
        .iter()
        .find(|w| w.source.as_ref() == "page_rasters");

    assert!(
        raster_warning.is_none(),
        "force_ocr_pages with all-out-of-range pages must not emit a page_rasters warning \
         (no document-level bypass occurred); got: {:?}",
        result
            .processing_warnings
            .iter()
            .map(|w| (w.source.as_ref(), w.message.as_ref()))
            .collect::<Vec<_>>()
    );
}

/// When `include_page_rasters=true` but the active OCR backend uses document-level
/// processing (bypassing per-page rendering), a `ProcessingWarning` with
/// `source = "page_rasters"` must be emitted.
///
/// This is the only scenario where `None` rasters flow through the `force_ocr`
/// path while `used_ocr=true`. Exercises the warning guard in
/// `PdfExtractor::extract` (mod.rs).
///
/// A mock backend with `supports_document_processing() = true` is registered so
/// that `extract_with_ocr` takes the document-level bypass instead of per-page
/// rendering. The mock returns an empty result — enough to trigger the warning.
#[cfg(feature = "ocr")]
#[test]
fn test_include_page_rasters_emits_warning_on_document_level_ocr_bypass() {
    use std::path::Path;
    use std::sync::Arc;
    use xberg::core::config::{ImageExtractionConfig, OcrConfig};
    use xberg::plugins::{OcrBackend, OcrBackendType, Plugin};
    use xberg::types::ExtractedDocument;

    let pdf_path = test_documents_dir().join("pdf/fake_memo.pdf");
    if !pdf_path.exists() {
        eprintln!("SKIP: test_documents/pdf/fake_memo.pdf not present");
        return;
    }

    struct DocLevelMock;

    #[async_trait::async_trait]
    impl OcrBackend for DocLevelMock {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> xberg::Result<ExtractedDocument> {
            panic!("process_image must not be called for a document-level backend")
        }
        fn capabilities(&self) -> xberg::plugins::OcrCapabilities {
            xberg::plugins::OcrCapabilities {
                document_processing: true,
                ..Default::default()
            }
        }
        async fn process_document(&self, _: &Path, _: &OcrConfig) -> xberg::Result<ExtractedDocument> {
            Ok(ExtractedDocument::default())
        }
    }

    impl Plugin for DocLevelMock {
        fn name(&self) -> &str {
            "doc-level-mock-raster-warn"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> xberg::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> xberg::Result<()> {
            Ok(())
        }
    }

    xberg::plugins::register_ocr_backend(Arc::new(DocLevelMock)).unwrap();

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "doc-level-mock-raster-warn".to_string(),
            ..Default::default()
        }),
        ocr_mode: xberg::OcrMode::Force,
        images: Some(ImageExtractionConfig {
            include_page_rasters: true,
            ..Default::default()
        }),
        // Zero margins are what select the document-level OCR path; the non-zero defaults
        // (0.06 / 0.05) route to per-page image OCR instead, and this mock's `process_image`
        // panics by design. See `should_use_per_page_ocr_only_when_effective_margins_are_nonzero`. ~keep
        pdf_options: Some(xberg::PdfConfig {
            top_margin_fraction: Some(0.0),
            bottom_margin_fraction: Some(0.0),
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt
        .block_on(extract_uri_document(&pdf_path, None, &config))
        .expect("document-level OCR mock must succeed");

    xberg::plugins::unregister_ocr_backend("doc-level-mock-raster-warn").unwrap();

    let raster_warning = result
        .processing_warnings
        .iter()
        .find(|w| w.source.as_ref() == "page_rasters");

    assert!(
        raster_warning.is_some(),
        "expected a page_rasters ProcessingWarning when include_page_rasters=true \
         and OCR backend uses document-level processing; got warnings: {:?}",
        result
            .processing_warnings
            .iter()
            .map(|w| (w.source.as_ref(), w.message.as_ref()))
            .collect::<Vec<_>>()
    );
}

/// Regression test for #1077: PDFs containing embedded images (common in Acrobat Sign /
/// Word exports) must extract without "image dimension probe failed" errors. Every image
/// must be probeable by load_image_for_ocr, extract_image_metadata, and VLM pipelines —
/// raw pixel buffers are re-encoded to PNG, DCT images pass through as JPEG, and no image
/// may escape as a headerless buffer with an undeterminable format.
///
/// Fixture: user_reports/mp_axmp_rec_en.pdf — the original bug reproducer.
#[test]
fn test_regression_1077_raw_pdf_images_re_encoded_as_png() {
    use xberg::core::config::ImageExtractionConfig;

    let path = test_documents_dir().join("user_reports/mp_axmp_rec_en.pdf");
    if !path.exists() {
        eprintln!("SKIP: user_reports/mp_axmp_rec_en.pdf not present");
        return;
    }

    let config = ExtractionConfig {
        images: Some(ImageExtractionConfig {
            extract_images: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt
        .block_on(extract_uri_document(&path, None, &config))
        .expect("extraction of mp_axmp_rec_en.pdf must succeed without probe errors");

    let images = result
        .images
        .as_ref()
        .expect("images must be Some when extract_images=true");

    assert!(
        !images.is_empty(),
        "mp_axmp_rec_en.pdf must yield at least one extracted image"
    );

    for img in images.iter() {
        let magic = &img.data[..8.min(img.data.len())];
        let magic_matches = match img.format.as_ref() {
            "png" => img.data.starts_with(b"\x89PNG\r\n\x1a\n"),
            "jpeg" => img.data.starts_with(b"\xff\xd8\xff"),
            "gif" => img.data.starts_with(b"GIF8"),
            "tiff" => img.data.starts_with(b"II") || img.data.starts_with(b"MM"),
            "bmp" => img.data.starts_with(b"BM"),
            "webp" => img.data.len() >= 12 && &img.data[0..4] == b"RIFF" && &img.data[8..12] == b"WEBP",
            other => panic!(
                "image at index {} has non-probeable format {other:?} (the #1077 regression: \
                 headerless/unrecognized image buffer); first 8 bytes: {magic:02x?}",
                img.image_index
            ),
        };
        assert!(
            magic_matches,
            "image at index {} declares format={:?} but data does not start with the matching \
             magic bytes; first 8 bytes: {magic:02x?}",
            img.image_index, img.format
        );
    }
}

/// `image_indices` on chunks must be empty when image extraction is disabled.
#[cfg(feature = "chunking")]
#[test]
fn test_chunk_image_indices_empty_when_images_disabled() {
    use xberg::core::config::{ChunkingConfig, ImageExtractionConfig};
    let path = test_documents_dir().join("pdf/embedded_images_tables.pdf");
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        images: Some(ImageExtractionConfig {
            extract_images: false,
            ..Default::default()
        }),
        chunking: Some(ChunkingConfig {
            max_characters: 500,
            ..Default::default()
        }),
        ..Default::default()
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt.block_on(extract_uri_document(&path, None, &config)).unwrap();

    if let Some(chunks) = result.chunks.as_ref() {
        for chunk in chunks {
            assert!(
                chunk.metadata.image_indices.is_empty(),
                "chunk must have no image_indices when extract_images=false"
            );
        }
    }
}

/// GH#1703: an OCR-only config (`ocr: Some(_)`, `images: None`) must not retain every
/// embedded image's raw bytes just because GH#1662's read gate needed them to run OCR.
/// `images` must come back empty and page `image_indices` must stay consistent (empty)
/// with it, while the document's own extracted text still comes through in `content`.
///
/// The OCR text of the picture is in `content` all the same: a picture that is sent to OCR
/// has an element that holds its text whether or not an `images` block asks for a
/// placeholder (GH#2068). ~keep
#[cfg(feature = "ocr")]
#[test]
fn test_ocr_only_config_returns_no_images() {
    use async_trait::async_trait;
    use xberg::core::config::{OcrConfig, PageConfig};
    use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
    use xberg::types::ExtractedDocument;

    const SENTINEL_OCR_TEXT: &str = "GH1703_SENTINEL_OCR_TEXT";
    const BACKEND_NAME: &str = "gh1703-fixed-text-ocr";

    struct FixedTextOcrBackend;

    #[async_trait]
    impl OcrBackend for FixedTextOcrBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _config: &OcrConfig) -> xberg::Result<ExtractedDocument> {
            let mut document = ExtractedDocument::default();
            document.content = SENTINEL_OCR_TEXT.to_string();
            Ok(document)
        }
    }

    impl Plugin for FixedTextOcrBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "0.0.0".to_string()
        }
        fn initialize(&self) -> xberg::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> xberg::Result<()> {
            Ok(())
        }
    }

    register_ocr_backend(std::sync::Arc::new(FixedTextOcrBackend)).unwrap();
    struct BackendGuard(&'static str);
    impl Drop for BackendGuard {
        fn drop(&mut self) {
            let _ = unregister_ocr_backend(self.0);
        }
    }
    let _guard = BackendGuard(BACKEND_NAME);

    let path = test_documents_dir().join("pdf/embedded_images_tables.pdf");
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        images: None,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let result = extract_uri_document_blocking(&path, None, &config).expect("extraction must succeed");

    assert!(
        result.images.as_ref().map(|v| v.is_empty()).unwrap_or(true),
        "ocr-only config (images: None) must not retain embedded image bytes; got {} image(s)",
        result.images.as_ref().map(|v| v.len()).unwrap_or(0)
    );
    assert_eq!(
        result.counts.images, 1,
        "DocumentCounts::images is documented as always populated, so dropping the bytes must not zero it"
    );

    if let Some(pages) = result.pages.as_ref() {
        for page in pages {
            assert!(
                page.image_indices.is_empty(),
                "page {} image_indices must be empty once images are dropped, got {:?}",
                page.page_number,
                page.image_indices
            );
        }
    }

    assert!(
        !result.content.trim().is_empty(),
        "document content must still be extracted when images are dropped"
    );
    assert!(
        result.content.contains(SENTINEL_OCR_TEXT),
        "the OCR text of the picture must be in content without an `images` block; got content:\n{}",
        result.content
    );
}

/// Extracts `embedded_images_tables.pdf` with embedded-image OCR on, `images` unset and
/// `pdf_options.extract_images` as given; returns the number of images in the result. Each caller
/// passes its own backend name because the OCR registry is process-global and the tests run in parallel.
#[cfg(feature = "ocr")]
fn images_after_embedded_image_ocr(pdf_extract_images: bool, backend_name: &'static str) -> Option<usize> {
    use async_trait::async_trait;
    use xberg::PdfConfig;
    use xberg::core::config::OcrConfig;
    use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
    use xberg::types::ExtractedDocument;

    const SENTINEL_OCR_TEXT: &str = "GH4348_SENTINEL_OCR_TEXT";

    struct FixedTextOcrBackend(&'static str);

    #[async_trait]
    impl OcrBackend for FixedTextOcrBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _config: &OcrConfig) -> xberg::Result<ExtractedDocument> {
            let mut document = ExtractedDocument::default();
            document.content = SENTINEL_OCR_TEXT.to_string();
            Ok(document)
        }
    }

    impl Plugin for FixedTextOcrBackend {
        fn name(&self) -> &str {
            self.0
        }
        fn version(&self) -> String {
            "0.0.0".to_string()
        }
        fn initialize(&self) -> xberg::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> xberg::Result<()> {
            Ok(())
        }
    }

    register_ocr_backend(std::sync::Arc::new(FixedTextOcrBackend(backend_name))).unwrap();
    struct BackendGuard(&'static str);
    impl Drop for BackendGuard {
        fn drop(&mut self) {
            let _ = unregister_ocr_backend(self.0);
        }
    }
    let _guard = BackendGuard(backend_name);

    let path = test_documents_dir().join("pdf/embedded_images_tables.pdf");
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: backend_name.to_string(),
            ..Default::default()
        }),
        ocr_embedded_images: Some(true),
        images: None,
        pdf_options: Some(PdfConfig {
            extract_images: pdf_extract_images,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let result = extract_uri_document_blocking(&path, None, &config).expect("extraction must succeed");

    result.images.as_ref().map(Vec::len)
}

/// GH#4348: `pdf_options.extract_images` asks for the images in the result, so running OCR on
/// the embedded images (`ocr_embedded_images`) must not drop them afterwards. ~keep
#[cfg(feature = "ocr")]
#[test]
fn test_pdf_extract_images_survives_embedded_image_ocr() {
    assert_eq!(
        images_after_embedded_image_ocr(true, "gh4348-fixed-text-ocr-extract-images"),
        Some(1),
        "pdf_options.extract_images must keep the embedded image after it is OCR'd"
    );
}

/// GH#4348 counterpart: `pdf_options` set with `extract_images = false` asks for no images, so
/// embedded-image OCR must still return none. ~keep
#[cfg(feature = "ocr")]
#[test]
fn test_pdf_options_without_extract_images_returns_no_images_after_ocr() {
    assert_eq!(
        images_after_embedded_image_ocr(false, "gh4348-fixed-text-ocr-no-extract-images"),
        None,
        "pdf_options without extract_images must not retain OCR-only images"
    );
}

/// GH#1703, OCR-text-survives variant: `images: Some(extract_images: false)` leaves
/// `inject_placeholders` at its default `true`, so the PDF extractor creates
/// `ElementKind::Image` elements and `render_plain`/`render_markdown` read
/// `ExtractedImage.ocr_result` off them while rendering `content`. This is the
/// config shape the GH#1703 fix must not regress: `should_retain_images_after_ocr`
/// says drop the bytes (extract_images is false), but `drop_ocr_only_images` must run
/// AFTER `derive_extraction_result` has already rendered that OCR text into `content`,
/// or this test goes red with the bytes AND the text both gone.
#[cfg(feature = "ocr")]
#[test]
fn test_ocr_only_config_with_placeholders_preserves_ocr_text() {
    use async_trait::async_trait;
    use xberg::core::config::{ImageExtractionConfig, OcrConfig};
    use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
    use xberg::types::ExtractedDocument;

    const SENTINEL_OCR_TEXT: &str = "GH1703_PLACEHOLDER_SENTINEL_OCR_TEXT";
    const BACKEND_NAME: &str = "gh1703-placeholders-fixed-text-ocr";

    struct FixedTextOcrBackend;

    #[async_trait]
    impl OcrBackend for FixedTextOcrBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _config: &OcrConfig) -> xberg::Result<ExtractedDocument> {
            let mut document = ExtractedDocument::default();
            document.content = SENTINEL_OCR_TEXT.to_string();
            Ok(document)
        }
    }

    impl Plugin for FixedTextOcrBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "0.0.0".to_string()
        }
        fn initialize(&self) -> xberg::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> xberg::Result<()> {
            Ok(())
        }
    }

    register_ocr_backend(std::sync::Arc::new(FixedTextOcrBackend)).unwrap();
    struct BackendGuard(&'static str);
    impl Drop for BackendGuard {
        fn drop(&mut self) {
            let _ = unregister_ocr_backend(self.0);
        }
    }
    let _guard = BackendGuard(BACKEND_NAME);

    let path = test_documents_dir().join("pdf/embedded_images_tables.pdf");
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        images: Some(ImageExtractionConfig {
            extract_images: false,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let result = extract_uri_document_blocking(&path, None, &config).expect("extraction must succeed");

    assert!(
        result.images.as_ref().map(|v| v.is_empty()).unwrap_or(true),
        "extract_images=false must not retain embedded image bytes even though OCR ran; \
         got {} image(s)",
        result.images.as_ref().map(|v| v.len()).unwrap_or(0)
    );
    assert!(
        result.content.contains(SENTINEL_OCR_TEXT),
        "embedded-image OCR text must still land in content even though the raw image \
         bytes are dropped; got content:\n{}",
        result.content
    );
}
