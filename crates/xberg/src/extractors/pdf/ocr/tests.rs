// ~keep Nested (rather than flattened into this file directly) so that
// `direct_image_decode_api_calls_are_audited` (extraction/image_decode.rs), which recognizes
// the test exemption by an inline module's ident rather than by file path, still exempts this
// module's direct decoder calls exactly as it did when this file's content was a `mod tests {
// ... }` block nested inside the old monolithic ocr.rs. The name match with the containing
// file-module is therefore deliberate, not an oversight.
#[allow(clippy::module_inception)]
pub(super) mod tests {
    use super::super::document::*;
    use super::super::pipeline::*;
    use super::super::rendering::*;
    use super::super::scoring::*;
    use crate::core::config::ExtractionConfig;
    use crate::core::config::OcrQualityThresholds;
    use std::borrow::Cow;

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    mod retry_timeout_stop_tests;

    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    mod mixed_cell_only_tables;

    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    mod mixed_table_page_number;

    #[cfg(feature = "pdf")]
    mod layout_page_frame;

    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "liter-llm",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    mod vlm_markdown_mixed_route;

    #[cfg(feature = "ocr")]
    fn t() -> OcrQualityThresholds {
        OcrQualityThresholds::default()
    }

    #[cfg(feature = "ocr")]
    fn boundary(page_number: u32, byte_start: usize, byte_end: usize) -> crate::types::PageBoundary {
        crate::types::PageBoundary {
            byte_start,
            byte_end,
            page_number,
        }
    }

    /// Minimal `PdfParagraph` fixture: same shape `ocr_doc_to_layout_paragraphs`
    /// produces (empty `lines`, no layout region/caption), just enough for
    /// `apply_ocr_text_list_fallback`. Not layout-gated: `apply_ocr_text_list_fallback`
    /// itself no longer requires `layout-detection` (#713), and this fixture is reused
    /// by the non-layout-route tests below.
    #[cfg(feature = "ocr")]
    fn ocr_paragraph(text: &str) -> crate::pdf::structure::types::PdfParagraph {
        crate::pdf::structure::types::PdfParagraph {
            text: text.to_string(),
            lines: Vec::new(),
            dominant_font_size: 12.0,
            heading_level: None,
            is_bold: false,
            is_list_item: false,
            is_code_block: false,
            is_formula: false,
            is_page_furniture: false,
            layout_class: None,
            layout_region_path: None,
            ocr_source_spans: Vec::new(),
            caption_for: None,
            block_bbox: None,
            word_count: text.split_whitespace().count(),
        }
    }

    #[cfg(feature = "pdf")]
    fn disabled_page_margins() -> crate::pdf::native::text::PageMarginFractions {
        crate::pdf::native::text::PageMarginFractions { top: 0.0, bottom: 0.0 }
    }

    #[cfg(feature = "pdf")]
    fn pdf_config_with_disabled_page_margins() -> crate::core::config::PdfConfig {
        crate::core::config::PdfConfig {
            top_margin_fraction: Some(0.0),
            bottom_margin_fraction: Some(0.0),
            ..Default::default()
        }
    }

    /// Builds a PUA-heavy string simulating an undecodable glyph-index text layer:
    /// a font whose CID/glyph indices resolve into the Private Use Area rather than
    /// real Unicode (issue #1254).
    #[cfg(feature = "ocr")]
    fn pua_garbage_text() -> String {
        (0..200)
            .map(|i| char::from_u32(0xE000 + (i % 400)).expect("valid PUA codepoint"))
            .collect::<String>()
            .chars()
            .collect::<Vec<char>>()
            .chunks(6)
            .map(|chunk| chunk.iter().collect::<String>())
            .collect::<Vec<String>>()
            .join(" ")
    }

    /// Builds a gate decision with explicit fallback / whole-document-failure
    /// flags and otherwise-empty stats, for exercising `evaluate_ocr_skip_gate`
    /// independently of the native-text heuristics.
    #[cfg(feature = "ocr")]
    fn gate_decision(fallback: bool, whole_doc_failure: bool) -> OcrFallbackDecision {
        OcrFallbackDecision {
            stats: NativeTextStats::from(""),
            avg_non_whitespace: 0.0,
            avg_alnum: 0.0,
            fallback,
            failing_pages: Vec::new(),
            whole_doc_failure,
        }
    }

    /// A minimal N-page PDF (no content stream, just a MediaBox per page), built the
    /// same way `crate::pdf::render::build_minimal_pdf_with_mediabox` builds a one-page
    /// version: a hand-written Catalog/Pages/Page object graph with its own xref table.
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    fn build_minimal_multi_page_pdf(page_count: usize) -> Vec<u8> {
        // 200pt squares: small, fast, and enough for the render-dispatch guard below.
        build_minimal_multi_page_pdf_with_media_box(page_count, 200, 200)
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    fn build_minimal_multi_page_pdf_with_media_box(page_count: usize, width_pt: u32, height_pt: u32) -> Vec<u8> {
        build_minimal_pdf_with_media_boxes(&vec![(width_pt, height_pt); page_count])
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    fn build_minimal_pdf_with_media_boxes(media_boxes: &[(u32, u32)]) -> Vec<u8> {
        let page_count = media_boxes.len();
        let mut buf = Vec::<u8>::new();
        buf.extend_from_slice(b"%PDF-1.4\n");
        let mut offsets = Vec::new();

        offsets.push(buf.len());
        buf.extend_from_slice(b"1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n");

        offsets.push(buf.len());
        let kids: String = (0..page_count).map(|i| format!("{} 0 R ", 3 + i)).collect();
        buf.extend_from_slice(
            format!(
                "2 0 obj\n<</Type /Pages /Kids [{}] /Count {}>>\nendobj\n",
                kids.trim_end(),
                page_count
            )
            .as_bytes(),
        );

        for (i, (width_pt, height_pt)) in media_boxes.iter().enumerate() {
            offsets.push(buf.len());
            let obj_num = 3 + i;
            buf.extend_from_slice(
                format!(
                    "{} 0 obj\n<</Type /Page /MediaBox [0 0 {} {}] /Parent 2 0 R>>\nendobj\n",
                    obj_num, width_pt, height_pt
                )
                .as_bytes(),
            );
        }

        let xref_offset = buf.len();
        let total_objs = 2 + page_count + 1;
        buf.extend_from_slice(b"xref\n");
        buf.extend_from_slice(format!("0 {}\n", total_objs).as_bytes());
        buf.extend_from_slice(b"0000000000 65535 f \n");
        for off in &offsets {
            buf.extend_from_slice(format!("{:010} 00000 n \n", off).as_bytes());
        }
        buf.extend_from_slice(format!("trailer\n<</Size {} /Root 1 0 R>>\n", total_objs).as_bytes());
        buf.extend_from_slice(format!("startxref\n{}\n%%EOF\n", xref_offset).as_bytes());
        buf
    }

    /// #1690/#1747: `render_selected_pages_from_document` must actually dispatch page
    /// renders across the thread pool, not merely be fast. A wall-clock threshold on a
    /// shared build box is the flaky test this round already has one of
    /// (xberg-enterprise#2786); this asserts the MECHANISM instead of its timing
    /// consequence, so it cannot flake under load -- it either used more than one OS
    /// thread to render the batch or it did not, independent of how long that took.
    ///
    /// The render calls run inside a thread pool this test builds itself (4 threads,
    /// not the ambient global pool), so the assertion never depends on how many CPUs the
    /// host reports. 20 pages against 4 pool threads leaves no reasonable path for rayon
    /// to keep every page on the calling thread: `.par_iter()` on a slice is an
    /// `IndexedParallelIterator`, whose recursive `join`-based splitting hands half the
    /// remaining range to a stolen thread whenever one is idle, and this batch has far
    /// more real per-page rendering work (rasterizing a full page) than the handful of
    /// pages needed for a work-stealing pool to actually steal.
    ///
    /// #1747: two defects let this pass without observing parallel dispatch at all. The
    /// recorded thread set is process-global, so it is scoped here to this pool's own
    /// named threads (`RENDER_POOL_PREFIX`) rather than every thread the whole process
    /// ever ran a render on -- otherwise a concurrently running extraction adds its own
    /// thread ids and a sequential regression can still read as parallel. And a freshly
    /// built pool's workers start asleep: rayon wakes a sleeper through a futex, so the
    /// thread running `install` can race through this batch before any wake lands and a
    /// genuinely parallel pass records a single thread. `pool.broadcast` blocks until
    /// every worker has run it, warming the pool before the measured dispatch -- the same
    /// two fixes `pdf::native::images::parallel_tests` applies for #1732. ~keep
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    const RENDER_POOL_PREFIX: &str = "xberg-render-guard";

    /// Pins the free-memory figure the OCR route sizes its batch from, and restores the real
    /// reading on drop, so a test that drives the whole route asserts on the behaviour under
    /// test rather than on how much memory the machine running it happens to have free.
    ///
    /// The override is process-wide, so every test that takes one is `#[serial]`. Dropping it
    /// restores the reading even if the test panics.
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    struct PinnedAvailableMemory;

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    impl PinnedAvailableMemory {
        fn set(bytes: usize) -> Self {
            assert_ne!(bytes, 0, "zero means 'not pinned', so it cannot be pinned");
            TEST_AVAILABLE_MEMORY.store(bytes, std::sync::atomic::Ordering::SeqCst);
            Self
        }
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    impl Drop for PinnedAvailableMemory {
        fn drop(&mut self) {
            TEST_AVAILABLE_MEMORY.store(0, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
    struct PinnedRecognitionSessions;

    #[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
    impl PinnedRecognitionSessions {
        fn set(sessions: usize) -> Self {
            assert_ne!(sessions, 0, "zero means 'not pinned', so it cannot be pinned");
            TEST_RECOGNITION_SESSIONS.store(sessions, std::sync::atomic::Ordering::SeqCst);
            Self
        }
    }

    #[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
    impl Drop for PinnedRecognitionSessions {
        fn drop(&mut self) {
            TEST_RECOGNITION_SESSIONS.store(0, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Reads every page it is handed at once and answers with the width of the raster it read,
    /// so a test can tell which page's raster each read came from.
    #[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
    struct RasterWidthProbeBackend {
        name: &'static str,
        in_flight: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        peak: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        /// Reads wait until this many are in flight, with a time limit, unless zero.
        hold_until: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
    }

    #[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
    impl crate::plugins::Plugin for RasterWidthProbeBackend {
        fn name(&self) -> &str {
            self.name
        }

        fn version(&self) -> String {
            "1.0.0".to_string()
        }

        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
    #[async_trait::async_trait]
    impl crate::plugins::OcrBackend for RasterWidthProbeBackend {
        async fn process_image(
            &self,
            image_bytes: &[u8],
            _config: &crate::core::config::OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            use std::sync::atomic::Ordering;

            self.calls.fetch_add(1, Ordering::SeqCst);
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now, Ordering::SeqCst);
            let width = image::load_from_memory(image_bytes).map_or(0, |image| image.width());
            let target = self
                .hold_until
                .as_ref()
                .map(|target| target.load(Ordering::SeqCst))
                .unwrap_or(0);
            if target == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            } else {
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
                while self.in_flight.load(Ordering::SeqCst) < target && tokio::time::Instant::now() < deadline {
                    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                }
            }
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            Ok(crate::types::ExtractedDocument {
                // Long enough to bypass the short-text raster probe, which drops a short read.
                content: format!(
                    "Successful OCR page text repeated enough times to bypass the short-text raster probe. \
                     Successful OCR page text repeated enough times to bypass the short-text raster probe. \
                     Successful OCR page text repeated enough times to bypass the short-text raster probe. \
                     {width}"
                ),
                ..Default::default()
            })
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }
    }

    /// Root of the shared `test_documents` fixture corpus, resolved relative to this
    /// crate's manifest dir (mirrors the identically named helper in
    /// `crate::pdf::native::images` test module).
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    fn test_documents_dir() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("test_documents")
    }

    /// Minimal 2-page PDF (no content streams, just two bare `/Page` objects) for
    /// tests that need `extract_mixed_ocr_native` to target a specific *later* page.
    /// Mirrors `crate::pdf::render::build_minimal_pdf_with_mediabox`, which already
    /// renders successfully with no content stream.
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    fn build_minimal_two_page_pdf(w: f32, h: f32) -> Vec<u8> {
        build_minimal_two_page_pdf_with_sizes((w, h), (w, h))
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    pub(crate) fn build_minimal_two_page_pdf_with_sizes(first: (f32, f32), second: (f32, f32)) -> Vec<u8> {
        let mut buf = Vec::<u8>::new();
        buf.extend_from_slice(b"%PDF-1.4\n");

        let obj1_offset = buf.len();
        buf.extend_from_slice(b"1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n");

        let obj2_offset = buf.len();
        buf.extend_from_slice(b"2 0 obj\n<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2>>\nendobj\n");

        let obj3_offset = buf.len();
        buf.extend_from_slice(
            format!(
                "3 0 obj\n<</Type /Page /MediaBox [0 0 {} {}] /Parent 2 0 R>>\nendobj\n",
                first.0, first.1
            )
            .as_bytes(),
        );
        let obj4_offset = buf.len();
        buf.extend_from_slice(
            format!(
                "4 0 obj\n<</Type /Page /MediaBox [0 0 {} {}] /Parent 2 0 R>>\nendobj\n",
                second.0, second.1
            )
            .as_bytes(),
        );

        let xref_offset = buf.len();
        buf.extend_from_slice(b"xref\n");
        buf.extend_from_slice(b"0 5\n");
        buf.extend_from_slice(b"0000000000 65535 f \n");
        buf.extend_from_slice(format!("{:010} 00000 n \n", obj1_offset).as_bytes());
        buf.extend_from_slice(format!("{:010} 00000 n \n", obj2_offset).as_bytes());
        buf.extend_from_slice(format!("{:010} 00000 n \n", obj3_offset).as_bytes());
        buf.extend_from_slice(format!("{:010} 00000 n \n", obj4_offset).as_bytes());

        buf.extend_from_slice(b"trailer\n<</Size 5 /Root 1 0 R>>\n");
        buf.extend_from_slice(format!("startxref\n{}\n%%EOF\n", xref_offset).as_bytes());

        buf
    }

    include!("tests/noise_stage_scoring_tests.rs");

    #[cfg(all(feature = "layout-detection", feature = "ocr"))]
    fn test_ocr_element(
        text: &str,
        level: crate::types::OcrElementLevel,
        recognition: f64,
    ) -> crate::types::OcrElement {
        crate::types::OcrElement {
            text: text.to_string(),
            level,
            confidence: crate::types::OcrConfidence {
                detection: None,
                recognition,
            },
            ..Default::default()
        }
    }

    #[cfg(all(feature = "layout-detection", feature = "ocr"))]
    fn ocr_config_requesting_elements(
        min_level: crate::types::OcrElementLevel,
        min_confidence: f64,
    ) -> crate::core::config::OcrConfig {
        crate::core::config::OcrConfig {
            element_config: Some(crate::types::OcrElementConfig {
                include_elements: true,
                min_level,
                min_confidence,
                build_hierarchy: true,
            }),
            ..Default::default()
        }
    }

    #[cfg(all(feature = "layout-detection", feature = "ocr"))]
    fn element_texts(elements: Vec<crate::types::OcrElement>) -> Vec<String> {
        elements.into_iter().map(|element| element.text).collect()
    }

    /// Simulate NICS background checks table: many short numeric tokens.
    /// Characteristics:
    /// - Substantial non-whitespace content (1000+ chars)
    /// - Many short numeric tokens (1-4 chars, e.g., "0", "100", "500")
    /// - High fragmented_word_ratio (~70%)
    /// - Low avg_word_length (~2.5)
    /// - High consecutive_repeat_ratio (repeated numbers)
    #[cfg(feature = "ocr")]
    fn numeric_table_text() -> String {
        let mut text = String::new();
        for row in 0..20 {
            for col in 0..15 {
                let val = (row * col) % 1000;
                text.push_str(&format!("{} ", val));
            }
            text.push('\n');
        }
        text
    }

    /// Simulate math formula page: mix of words and short tokens.
    /// Real formula pages have "where", "define", "equation", "therefore" mixed with symbols.
    /// Characteristics:
    /// - Mixture of long and short tokens
    /// - Substantial content if multiple equations
    /// - Some fragmentation from mathematical notation
    /// - But not extreme critical fragmentation (< 0.80)
    #[cfg(feature = "ocr")]
    fn formula_text() -> String {
        let mut text = String::new();
        for i in 0..20 {
            text.push_str(&format!(
                "Definition {}: where variable equals expression and function applies therefore x y z\n",
                i
            ));
        }
        text
    }

    /// Simulate sparse form with short tokens: checkboxes, small fields.
    /// Characteristics:
    /// - Few non-whitespace chars (<30 per page, genuinely sparse)
    /// - Short tokens
    /// - Should trigger OCR (legitimately sparse, not just non-prose)
    #[cfg(feature = "ocr")]
    fn sparse_form_text() -> String {
        let text = r#"
[]  Yes
[]  No

Name: ___
"#;
        text.to_string()
    }

    #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
    fn rotated_ocr_metadata(final_width: u32, final_height: u32, orientation_degrees: i32) -> crate::types::Metadata {
        let mut metadata = crate::types::Metadata::default();
        metadata.additional.insert(
            crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(),
            serde_json::json!(final_width),
        );
        metadata.additional.insert(
            crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(),
            serde_json::json!(final_height),
        );
        metadata.additional.insert(
            crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY.into(),
            serde_json::json!(true),
        );
        metadata.additional.insert(
            crate::ocr_metadata_keys::OCR_ORIENTATION_DEGREES_METADATA_KEY.into(),
            serde_json::json!(orientation_degrees),
        );
        metadata
    }

    #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
    fn rotation_test_detection() -> crate::layout::DetectionResult {
        crate::layout::DetectionResult {
            page_width: 100,
            page_height: 200,
            detections: vec![crate::layout::LayoutDetection {
                class_name: crate::layout::LayoutClass::SectionHeader,
                confidence: 0.9,
                bbox: crate::layout::BBox {
                    x1: 10.0,
                    y1: 20.0,
                    x2: 30.0,
                    y2: 60.0,
                },
                quad: None,
            }],
            deformation: None,
        }
    }

    // ---------------------------------------------------------------------
    // #57 / #59 / #60 — the mixed PDF OCR path must not drop what it rebuilds.
    // ---------------------------------------------------------------------

    /// Native two-page document: page 1 native prose, page 2 native prose.
    fn native_two_page_document() -> crate::types::internal::InternalDocument {
        use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

        let mut doc = InternalDocument::new("pdf");
        doc.mime_type = "application/pdf".to_string();
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "native page one", 0).with_page(1));
        doc.push_element(InternalElement::text(ElementKind::PageBreak, "", 0));
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "native page two", 0).with_page(2));
        doc
    }

    fn ocr_table(markdown: &str, page_number: u32) -> crate::types::Table {
        let cells = vec![
            markdown
                .trim()
                .trim_matches('|')
                .split('|')
                .map(|cell| cell.trim().to_string())
                .collect(),
        ];
        crate::types::Table {
            cells,
            page_number,
            bounding_box: None,
            ..Default::default()
        }
    }

    /// Structured OCR result for one page: a paragraph plus a table it references.
    fn structured_ocr_page_with_table(page: u32) -> crate::types::internal::InternalDocument {
        use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
        use crate::types::ocr_elements::OcrElementLevel;

        let mut doc = InternalDocument::new("pdf");
        doc.push_element(
            InternalElement::text(
                ElementKind::OcrText {
                    level: OcrElementLevel::Block,
                },
                "ocr prose",
                0,
            )
            .with_page(page),
        );
        let table_index = doc.push_table(ocr_table("| a | b |", page));
        doc.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(page));
        doc
    }

    /// An already-assembled pipeline page document: one paragraph whose bbox is in the
    /// raster's *pixel* space with a bottom-left origin (`ocr_doc_to_paragraphs` has
    /// already flipped it using the raster height), plus one table carrying the raw
    /// top-left pixel rect that `push_table_element` copies onto its element.
    ///
    /// Raster is 1700x2200px; the paragraph sits 200-260px below the raster's top edge.
    #[cfg(feature = "pdf")]
    fn assembled_pipeline_page_document() -> crate::types::internal::InternalDocument {
        use crate::types::extraction::BoundingBox;
        use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

        let mut doc = InternalDocument::new("pdf");
        let mut paragraph = InternalElement::text(ElementKind::Paragraph, "hello", 0);
        paragraph.bbox = Some(BoundingBox {
            x0: 100.0,
            y0: 1940.0,
            x1: 300.0,
            y1: 2000.0,
        });
        doc.push_element(paragraph);

        let table_bbox = BoundingBox {
            x0: 100.0,
            y0: 200.0,
            x1: 300.0,
            y1: 400.0,
        };
        let mut table = ocr_table("| a | b |", 1);
        table.bounding_box = Some(table_bbox);
        let table_index = doc.push_table(table);
        let mut table_element = InternalElement::text(ElementKind::Table { table_index }, "", 0);
        table_element.bbox = Some(table_bbox);
        doc.push_element(table_element);

        doc
    }

    /// A single-page PDF with a landscape 200x100pt MediaBox and the given `/Rotate`.
    ///
    /// Mirrors the fixture builder in `layout_runner`'s tests, which is where the
    /// rotation convention exercised below is established.
    #[cfg(feature = "pdf")]
    fn rotated_landscape_pdf(rotation: i64) -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let page_id = document.new_object_id();
        let content_id = document.add_object(Stream::new(dictionary! {}, Vec::new()));

        let mut page = dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
            "Resources" => dictionary! {},
            "Contents" => content_id,
        };
        page.set("Rotate", rotation);
        document.objects.insert(page_id, Object::Dictionary(page));

        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );

        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("fixture PDF must serialize");
        bytes
    }

    /// A two-page PDF whose second page is too wide to render within a small `max_content_size` even at the
    /// lowest DPI, so rendering it fails after the first page rendered (and may have recorded a warning).
    #[cfg(feature = "pdf")]
    fn two_page_pdf_second_page_oversized() -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let mut kids = Vec::new();
        for media_box in [[100, 200], [20000, 8]] {
            let content = document.add_object(Stream::new(dictionary! {}, Vec::new()));
            let page = document.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), media_box[0].into(), media_box[1].into()],
                "Resources" => dictionary! {},
                "Contents" => content,
            });
            kids.push(Object::from(page));
        }
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 2 }),
        );
        let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("fixture PDF must serialize");
        bytes
    }

    /// Two-page PDF: page 1 an ordinary unrotated portrait page, page 2 a landscape MediaBox
    /// with the given `/Rotate`. Lets a test target `ocr_page_numbers = &[2]` and prove the
    /// rotation applied is page 2's own value, not page 0's/page 1's -- `rotated_landscape_pdf`
    /// above only builds a single page, which cannot distinguish "the correct page's rotation"
    /// from "whatever happens to be at index 0".
    #[cfg(feature = "pdf")]
    fn two_page_pdf_second_page_rotated(rotation: i64) -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let page1_id = document.new_object_id();
        let page2_id = document.new_object_id();
        let content1_id = document.add_object(Stream::new(dictionary! {}, Vec::new()));
        let content2_id = document.add_object(Stream::new(dictionary! {}, Vec::new()));

        let page1 = dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 100.into(), 200.into()],
            "Resources" => dictionary! {},
            "Contents" => content1_id,
        };
        document.objects.insert(page1_id, Object::Dictionary(page1));

        let mut page2 = dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
            "Resources" => dictionary! {},
            "Contents" => content2_id,
        };
        page2.set("Rotate", rotation);
        document.objects.insert(page2_id, Object::Dictionary(page2));

        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page1_id.into(), page2_id.into()],
                "Count" => 2,
            }),
        );

        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("fixture PDF must serialize");
        bytes
    }

    /// Build a single-line OCR "block" element carrying an hOCR `x_fsize` (points)
    /// attribute, mirroring what `ocr::hocr_parser` attaches for tesseract output.
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    fn ocr_font_block(text: &str, font_size_pt: &str, y0: f64, y1: f64) -> crate::types::internal::InternalElement {
        use crate::types::extraction::BoundingBox;
        use crate::types::internal::{ElementKind, InternalElement};
        use crate::types::ocr_elements::OcrElementLevel;

        let mut elem = InternalElement::text(
            ElementKind::OcrText {
                level: OcrElementLevel::Block,
            },
            text,
            0,
        );
        elem.bbox = Some(BoundingBox {
            x0: 10.0,
            y0,
            x1: 500.0,
            y1,
        });
        elem.attributes = Some(
            [("x_fsize".to_string(), font_size_pt.to_string())]
                .into_iter()
                .collect(),
        );
        elem
    }

    /// Two-page `Vec<Vec<PdfParagraph>>` with one large-font heading block, two
    /// ordered-list-marker blocks, and enough body prose (all at the same font size)
    /// to clear `MIN_BLOCKS_FOR_FONT_HEADING` and establish a reliable body-font
    /// baseline for the k-means heading heuristic.
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    fn heading_and_list_ocr_pages() -> Vec<Vec<crate::pdf::structure::types::PdfParagraph>> {
        let mut page1 = crate::types::internal::InternalDocument::new("test");
        page1.push_element(ocr_font_block("ANNUAL REPORT OVERVIEW", "28", 10.0, 50.0));
        page1.push_element(ocr_font_block(
            "This document summarizes the annual results for the reporting period in detail.",
            "11",
            60.0,
            90.0,
        ));
        page1.push_element(ocr_font_block(
            "1. First item in the numbered list of findings",
            "11",
            100.0,
            130.0,
        ));
        page1.push_element(ocr_font_block(
            "2. Second item continuing the numbered list of findings",
            "11",
            140.0,
            170.0,
        ));
        page1.push_element(ocr_font_block(
            "Additional narrative text follows describing the broader context for readers.",
            "11",
            180.0,
            210.0,
        ));

        let mut page2 = crate::types::internal::InternalDocument::new("test");
        page2.push_element(ocr_font_block(
            "Further discussion continues here with more explanatory prose for the reader.",
            "11",
            10.0,
            40.0,
        ));
        page2.push_element(ocr_font_block(
            "Another paragraph of body text appears on the second page of the document.",
            "11",
            50.0,
            80.0,
        ));

        vec![
            crate::pdf::structure::adapters::ocr_doc_to_paragraphs(
                &page1,
                1000,
                crate::pdf::structure::adapters::OcrFontSizeScale::uniform(1.0),
            ),
            crate::pdf::structure::adapters::ocr_doc_to_paragraphs(
                &page2,
                1000,
                crate::pdf::structure::adapters::OcrFontSizeScale::uniform(1.0),
            ),
        ]
    }

    /// Four OCR pages, each a large-font title and two body paragraphs; pages 2 to 4 end in a
    /// "Page N of 4" folio in the bottom margin, so no running footer spans every page.
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    fn folio_footed_ocr_pages() -> Vec<Vec<crate::pdf::structure::types::PdfParagraph>> {
        const PAGES: [(&str, &str, &str); 4] = [
            (
                "ANNUAL REPORT OVERVIEW",
                "This report summarises the packaging commitments the organisation made this year.",
                "Each commitment is scored against a published framework of five performance levels.",
            ),
            (
                "REPORTING FRAMEWORK",
                "The framework groups thirteen criteria into leadership, outcomes and operations.",
                "Members answer every core criterion and as many recommended criteria as they can.",
            ),
            (
                "OUR COMMITMENTS",
                "The action plan below is a public commitment to improving packaging sustainability.",
                "Members are encouraged to keep an internal plan with the steps behind each target.",
            ),
            (
                "SIGN OFF",
                "The chief financial officer approved this report on behalf of the whole organisation.",
                "Questions about the report can be sent to the covenant office by email or by phone.",
            ),
        ];
        PAGES
            .iter()
            .enumerate()
            .map(|(index, (title, first, second))| {
                let mut doc = crate::types::internal::InternalDocument::new("test");
                doc.push_element(ocr_font_block(title, "28", 10.0, 50.0));
                doc.push_element(ocr_font_block(first, "11", 60.0, 90.0));
                doc.push_element(ocr_font_block(second, "11", 100.0, 130.0));
                if index > 0 {
                    doc.push_element(ocr_font_block(&format!("Page {} of 4", index + 1), "11", 955.0, 975.0));
                }
                crate::pdf::structure::adapters::ocr_doc_to_paragraphs(
                    &doc,
                    1000,
                    crate::pdf::structure::adapters::OcrFontSizeScale::uniform(1.0),
                )
            })
            .collect()
    }

    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    fn segment_structure_text(pages: &[Vec<crate::pdf::structure::types::PdfParagraph>], ocr_text: bool) -> String {
        let doc = crate::pdf::structure::extract_document_structure_from_segments(
            crate::pdf::structure::adapters::segments_from_ocr_pages(pages),
            crate::pdf::structure::SegmentStructureConfig {
                k_clusters: crate::core::config::HierarchyConfig::default().k_clusters,
                tables: &[],
                outline_entries: &[],
                strip_repeating_text: false,
                include_headers: false,
                include_footers: false,
                include_footnotes: false,
                include_watermarks: false,
                used_structure_tree: false,
                ocr_text,
                image_positions: &[],
                images: None,
                inject_placeholders: false,
                layout_hints: None,
                allow_single_column: true,
                cancel_token: None,
                #[cfg(feature = "layout-detection")]
                layout_images: None,
                #[cfg(feature = "layout-detection")]
                layout_results: None,
                #[cfg(feature = "layout-detection")]
                table_model: crate::core::config::layout::TableModel::default(),
                #[cfg(feature = "layout-detection")]
                table_overlap_preference: crate::core::config::layout::TableOverlapPreference::default(),
                #[cfg(feature = "layout-detection")]
                acceleration: None,
                #[cfg(feature = "layout-detection")]
                session_thread_budget: 0,
                #[cfg(feature = "layout-detection")]
                split_at_formula_regions: false,
            },
        )
        .expect("segment structure pass");
        crate::rendering::render_plain(&doc)
    }

    /// Text an OCR backend returns when handed the recovered image XObject bytes.
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    const XOBJECT_RECOVERED_TEXT: &str = "RECOVERED FROM EMBEDDED IMAGE XOBJECT";

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    fn xobject_test_payload(content: &str) -> crate::types::ExtractedDocument {
        use crate::types::{Formula, ImagePreprocessingMetadata, LlmUsage, Metadata, Table};

        crate::types::ExtractedDocument {
            content: content.to_string(),
            metadata: Metadata {
                image_preprocessing: Some(ImagePreprocessingMetadata {
                    original_dimensions: (10, 20).into(),
                    original_dpi: (72.0, 72.0).into(),
                    target_dpi: 321,
                    scale_factor: 1.0,
                    auto_adjusted: false,
                    final_dpi: 321,
                    new_dimensions: None,
                    resample_method: "test".to_string(),
                    dimension_clamped: false,
                    calculated_dpi: None,
                    skipped_resize: true,
                    resize_error: None,
                }),
                ..Default::default()
            },
            tables: vec![std::sync::Arc::new(Table {
                cells: vec![vec!["header".to_string()], vec!["value".to_string()]],
                page_number: 99,
                ..Default::default()
            })],
            formulas: vec![Formula {
                latex: "x^2".to_string(),
                bbox: None,
                page: Some(99),
            }],
            llm_usage: vec![LlmUsage {
                model: "recovery-model".to_string(),
                source: "vlm_ocr".to_string(),
                input_tokens: Some(100),
                output_tokens: Some(50),
                total_tokens: Some(150),
                estimated_cost: Some(0.001),
                finish_reason: Some("stop".to_string()),
            }],
            ..Default::default()
        }
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    fn fallback_test_images(count: usize) -> Vec<crate::pdf::native::images::PageFallbackImage> {
        (0..count)
            .map(crate::pdf::native::images::PageFallbackImage::placeholder_jpeg)
            .collect()
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    struct XObjectPayloadBackend {
        result: crate::types::ExtractedDocument,
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    impl crate::plugins::Plugin for XObjectPayloadBackend {
        fn name(&self) -> &str {
            "xobject-payload-test-backend"
        }

        fn version(&self) -> String {
            "1.0.0".to_string()
        }

        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    #[async_trait::async_trait]
    impl crate::plugins::OcrBackend for XObjectPayloadBackend {
        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }

        fn supports_language(&self, _: &str) -> bool {
            true
        }

        async fn process_image(
            &self,
            _: &[u8],
            _: &crate::core::config::OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(self.result.clone())
        }
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    async fn assert_xobject_result_exceeds_content_budget(result: crate::types::ExtractedDocument) {
        let backend: std::sync::Arc<dyn crate::plugins::OcrBackend> = std::sync::Arc::new(XObjectPayloadBackend {
            result,
            calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        });
        let limits = crate::extractors::security::SecurityLimits {
            max_content_size: 8,
            ..Default::default()
        };
        let mut budget = crate::extractors::security::SecurityBudget::from_limits(&limits);

        let error = recover_image_xobjects(
            &backend,
            &fallback_test_images(1),
            0,
            1,
            &crate::core::config::OcrConfig::default(),
            XObjectRecoveryContext::with_budget(crate::plugins::set::default_plugin_set(), &mut budget, None),
        )
        .await
        .expect_err("structured recovery text above max_content_size must fail closed");

        assert!(matches!(error, crate::XbergError::Security { .. }));
    }

    /// The reporter's error in #1444, verbatim.
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    const VLM_NO_CONTENT_ERROR: &str = "VLM OCR returned no content";

    /// Single page carrying exactly one embedded DCT/JPEG image XObject; already relied on
    /// by `test_page_ocr_fallback_image_bytes_recovers_real_image` in
    /// `crate::pdf::native::images`.
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    fn single_xobject_fixture_bytes() -> Vec<u8> {
        let pdf_path = test_documents_dir().join("pdf/embedded_images_tables.pdf");
        assert!(pdf_path.exists(), "missing fixture: {}", pdf_path.display());
        std::fs::read(&pdf_path).expect("failed to read test PDF fixture")
    }

    /// One 72x72 page painted edge to edge by a single stored JPEG and nothing else: the only
    /// page shape whose original JPEG stands for the whole page, so the pipeline-level
    /// recovery may substitute it for the page.
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    fn full_page_jpeg_fixture_bytes() -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(&image::RgbImage::new(32, 24), 32, 24, image::ColorType::Rgb8.into())
            .unwrap();
        let mut doc = Document::with_version("1.7");
        let pages = doc.new_object_id();
        let image = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => 32, "Height" => 24,
                "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "DCTDecode",
            },
            jpeg,
        ));
        let content = doc.add_object(Stream::new(dictionary! {}, b"q 72 0 0 72 0 0 cm /Im0 Do Q".to_vec()));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages,
            "MediaBox" => vec![Object::Integer(0), Object::Integer(0), Object::Integer(72), Object::Integer(72)],
            "Contents" => content, "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => image } },
        });
        doc.objects.insert(
            pages,
            Object::Dictionary(
                dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1 },
            ),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        bytes
    }

    /// Whether these bytes are the recovered image XObject (an embedded JPEG) rather than
    /// the whole-page raster, which this module always encodes as PNG.
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    fn is_embedded_jpeg(data: &[u8]) -> bool {
        data.starts_with(&[0xFF, 0xD8])
    }

    /// Two pages: page one is the already-verified single-page embedded-image fixture
    /// (`single_xobject_fixture_bytes`), page two is a synthetic, deliberately tiny blank
    /// page with no image XObjects. Built by renumbering both source documents' objects
    /// into one, the same technique lopdf's own merge example uses, so each page keeps its
    /// own valid object graph (content stream, resources, XObjects) under one Pages tree.
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    fn two_page_pdf_one_page_has_embedded_image() -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};
        use std::collections::BTreeMap;

        let doc1 = Document::load_mem(&single_xobject_fixture_bytes()).expect("fixture PDF must parse");
        let doc2 = {
            let mut d = Document::with_version("1.5");
            let pages_id = d.new_object_id();
            let content_id = d.add_object(Stream::new(dictionary! {}, Vec::new()));
            let page_id = d.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), 20.into(), 20.into()],
                "Resources" => dictionary! {},
                "Contents" => content_id,
            });
            d.objects.insert(
                pages_id,
                Object::Dictionary(dictionary! {
                    "Type" => "Pages",
                    "Kids" => vec![page_id.into()],
                    "Count" => 1,
                }),
            );
            let catalog_id = d.add_object(dictionary! {
                "Type" => "Catalog",
                "Pages" => pages_id,
            });
            d.trailer.set("Root", catalog_id);
            d
        };

        let mut max_id = 1;
        let mut documents_pages: BTreeMap<lopdf::ObjectId, Object> = BTreeMap::new();
        let mut documents_objects: BTreeMap<lopdf::ObjectId, Object> = BTreeMap::new();
        for mut doc in [doc1, doc2] {
            doc.renumber_objects_with(max_id);
            max_id = doc.max_id + 1;
            for (_, object_id) in doc.get_pages() {
                documents_pages.insert(object_id, doc.get_object(object_id).unwrap().to_owned());
            }
            documents_objects.extend(doc.objects);
        }

        let mut document = Document::with_version("1.5");
        for (object_id, object) in documents_objects {
            document.objects.insert(object_id, object);
        }

        let pages_id: lopdf::ObjectId = (max_id, 0);
        max_id += 1;
        let catalog_id: lopdf::ObjectId = (max_id, 0);

        let mut kids = Vec::new();
        for (object_id, object) in documents_pages {
            if let Object::Dictionary(mut dict) = object {
                dict.set("Parent", pages_id);
                document.objects.insert(object_id, Object::Dictionary(dict));
                kids.push(Object::Reference(object_id));
            }
        }
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids.clone(),
                "Count" => kids.len() as i64,
            }),
        );
        document.objects.insert(
            catalog_id,
            Object::Dictionary(dictionary! {
                "Type" => "Catalog",
                "Pages" => pages_id,
            }),
        );
        document.trailer.set("Root", catalog_id);
        document.max_id = max_id;

        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("merged fixture PDF must serialize");
        bytes
    }

    /// A minimal `OcrBackend` that counts how many times `process_image` actually ran,
    /// shared by the cancellation tests below. Does not implement `process_document`, so
    /// a non-empty `images` slice always drives the per-page batch loop in
    /// `extract_with_ocr_for_page` (the fan-out under test) rather than the document-level
    /// branch exercised by `test_process_document_propagation` above.
    #[cfg(feature = "ocr")]
    struct CountingOcrBackend {
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    #[cfg(feature = "ocr")]
    #[async_trait::async_trait]
    impl crate::plugins::OcrBackend for CountingOcrBackend {
        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(
            &self,
            _: &[u8],
            _: &crate::core::config::OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(crate::types::ExtractedDocument::default())
        }
    }

    #[cfg(feature = "ocr")]
    impl crate::plugins::Plugin for CountingOcrBackend {
        fn name(&self) -> &str {
            "cancel-counting-backend"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    /// GH#1645 fixtures: an `ExtractedDocument` with one OCR-backend word element, ready to
    /// hand to `build_mixed_ocr_page_document`.
    #[cfg(feature = "pdf")]
    fn backend_result_with_one_element(page_number: u32) -> crate::types::ExtractedDocument {
        crate::types::ExtractedDocument {
            content: "scanned prose".to_string(),
            ocr_elements: vec![crate::types::OcrElement {
                text: "word".to_string(),
                page_number,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[cfg(feature = "pdf")]
    fn ocr_config_including_elements() -> crate::core::config::OcrConfig {
        crate::core::config::OcrConfig {
            element_config: Some(crate::types::OcrElementConfig {
                include_elements: true,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    mod confidence_and_cancellation;
    mod geometry_and_margins;
    mod layout_and_detection;
    mod page_hints_and_bboxes;
    mod per_page_pipeline_routes;
    mod rendering_and_parallel_batches;
    mod structured_merge_and_quality;
    mod xobject_recovery;
}
