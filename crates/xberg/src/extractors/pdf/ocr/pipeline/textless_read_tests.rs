//! A page sent to OCR for its uncovered text is read without its native glyphs, and keeps its native
//! lines beside the read.

use super::*;
use crate::core::config::OcrConfig;
use crate::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use std::sync::Arc;

const BACKEND: &str = "textless-read-backend";
const NATIVE: &str = "Admission $4 at the door";
const READ: &str = "Scanned notice about the library\nThe committee met on Tuesday to discuss the budget.";

/// Reads the page as `READ`. Ink where the native line stands adds that line, with its sign misread.
struct InkRead;

impl Plugin for InkRead {
    fn name(&self) -> &str {
        BACKEND
    }
    fn version(&self) -> String {
        "1.0.0".to_owned()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for InkRead {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, bytes: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
        let image = image::load_from_memory(bytes).expect("a page image").to_luma8();
        let (width, height) = image.dimensions();
        // The native line stands in the middle band of the page; the picture stands below it. ~keep
        let inked = (height * 3 / 10..height * 7 / 10).any(|y| (0..width).any(|x| image.get_pixel(x, y)[0] < 128));
        let content = if inked {
            format!("{READ}\nAdmission S4 at the door")
        } else {
            READ.to_owned()
        };
        Ok(crate::ExtractedDocument {
            content,
            ..Default::default()
        })
    }
}

struct BackendGuard;
impl Drop for BackendGuard {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend(BACKEND);
    }
}

/// A page with `NATIVE` as native text in its middle and a filled block, the picture, at its foot.
fn pdf() -> bytes::Bytes {
    let content = format!("BT /F1 12 Tf 20 48 Td ({NATIVE}) Tj ET 20 6 120 14 re f");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F1 5 0 R >> >> \
         /Contents 4 0 R >>"
            .to_owned(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for offset in &offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    let trailer = format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        offsets.len() + 1
    );
    bytes.extend_from_slice(trailer.as_bytes());
    bytes::Bytes::from(bytes)
}

/// The selected-page route of the page, listed as a sparse body (`preserve`) or as margin-only (`band`).
async fn read_page(preserve: &[u32], band: &[u32]) -> String {
    register_ocr_backend(Arc::new(InkRead)).unwrap();
    let _guard = BackendGuard;
    let boundaries = [crate::types::PageBoundary {
        byte_start: 0,
        byte_end: NATIVE.len(),
        page_number: 1,
    }];
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND.to_owned(),
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };
    let run = extract_mixed_ocr_native_with_layout_inputs(
        NATIVE,
        &boundaries,
        MixedOcrPageSelection {
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            probe_reads: None,
            ocr: &[1],
            single_block: &[],
            preserve_native: preserve,
            native_script: &[],
            band_kept: band,
            textless: &[1],
            native_layers: Some(Arc::new(ahash::AHashMap::from([(1, NATIVE.to_owned())]))),
            hidden_layer_backend: None,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            single_native_type0_page: None,
            raster_dpis: None,
        },
        &pdf(),
        &config,
        AllPagesFailedPolicy::PreserveNative,
        #[cfg(feature = "layout-detection")]
        MixedLayoutInputs::Resolve(None),
    )
    .await
    .unwrap_or_else(|failed| panic!("the page reads: {:?}", failed.error));
    run.output.0
}

#[tokio::test]
#[serial_test::serial]
async fn native_glyphs_are_not_in_the_ocr_raster_of_a_sent_page() {
    for (preserve, band) in [(&[1u32][..], &[][..]), (&[][..], &[1u32][..])] {
        let text = read_page(preserve, band).await;
        assert!(text.contains("committee met"), "{text:?}");
        assert!(!text.contains("S4"), "the read saw native ink: {text:?}");
        assert_eq!(text.matches(NATIVE).count(), 1, "the native line stays once: {text:?}");
    }
}

#[tokio::test]
#[serial_test::serial]
async fn a_native_line_with_a_misread_sign_is_printed_once() {
    for (preserve, band) in [(&[1u32][..], &[][..]), (&[][..], &[1u32][..])] {
        let text = read_page(preserve, band).await;
        assert_eq!(text.matches("Admission").count(), 1, "{text:?}");
    }
}
