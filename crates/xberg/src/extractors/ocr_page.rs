//! The page an OCR read starts from, and every re-read of it.
//!
//! A page is either an encoded image or an uncompressed RGB8 raster. The raster is read directly by
//! backends that can ([`OcrBackend::process_rgb_pixels`]) and is encoded to a PNG only when a backend
//! or a retry needs the encoded form, once, and shared afterwards.

use crate::core::config::OcrConfig;
use crate::plugins::{OcrBackend, OcrRaster};
use crate::types::ExtractedDocument;
use bytes::Bytes;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(crate) enum OcrPage {
    /// An encoded image (PNG, JPEG, ...), shared without copying.
    Encoded(Bytes),
    /// An uncompressed RGB8 raster whose PNG form is produced on demand.
    Raster(Arc<OcrRaster>),
}

impl From<Bytes> for OcrPage {
    fn from(bytes: Bytes) -> Self {
        Self::Encoded(bytes)
    }
}

impl From<Arc<Vec<u8>>> for OcrPage {
    fn from(bytes: Arc<Vec<u8>>) -> Self {
        Self::Encoded(crate::plugins::shared_image_bytes(&bytes))
    }
}

impl From<Arc<OcrRaster>> for OcrPage {
    fn from(raster: Arc<OcrRaster>) -> Self {
        Self::Raster(raster)
    }
}

impl OcrPage {
    /// The encoded form: the bytes themselves, or the raster's lazily encoded PNG.
    #[cfg(any(test, all(feature = "ocr", feature = "pdf")))]
    pub(crate) fn encoded(&self) -> crate::Result<Bytes> {
        match self {
            Self::Encoded(bytes) => Ok(bytes.clone()),
            Self::Raster(raster) => Ok(crate::plugins::shared_image_bytes(&raster.encoded_png()?)),
        }
    }

    /// [`Self::encoded`] that encodes a large raster off the async executor.
    pub(crate) async fn encoded_async(&self) -> crate::Result<Bytes> {
        match self {
            Self::Encoded(bytes) => Ok(bytes.clone()),
            Self::Raster(raster) => Ok(crate::plugins::shared_image_bytes(&raster.encoded_png_async().await?)),
        }
    }

    /// Bytes this page keeps live: the encoded image, or the raster's pixels and any PNG made from them.
    #[cfg(any(test, all(feature = "ocr", feature = "pdf")))]
    pub(crate) fn held_bytes(&self) -> usize {
        match self {
            Self::Encoded(bytes) => bytes.len(),
            Self::Raster(raster) => raster.rgb().len().saturating_add(raster.encoded_len()),
        }
    }

    /// Read the page with `backend`: pixels directly for a raster, encoded bytes otherwise.
    pub(crate) async fn read<B: OcrBackend + ?Sized>(
        &self,
        backend: &B,
        config: &OcrConfig,
    ) -> crate::Result<ExtractedDocument> {
        match self {
            Self::Encoded(bytes) => backend.process_image_owned(bytes.clone(), config).await,
            Self::Raster(raster) => backend.process_rgb_pixels(Arc::clone(raster), config).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_page_encodes_once_and_shares_the_png() {
        let raster = Arc::new(OcrRaster::from_rgb8(vec![200; 4 * 4 * 3], 4, 4).unwrap());
        let page = OcrPage::from(Arc::clone(&raster));
        assert!(!raster.is_encoded(), "building a page must not encode it");
        let first = page.encoded().unwrap();
        let second = page.encoded().unwrap();
        assert_eq!(first.as_ptr(), second.as_ptr(), "the PNG is encoded once and shared");
        assert!(raster.is_encoded());
        assert!(first.starts_with(&[0x89, b'P', b'N', b'G']));
    }

    /// A raster above the blocking threshold is encoded off the executor, yet shares the very PNG a
    /// synchronous encode would have produced, and the page-level async accessor agrees.
    #[tokio::test]
    async fn large_raster_encodes_on_the_blocking_pool_and_shares_one_png() {
        let raster = Arc::new(OcrRaster::from_rgb8(vec![90; 600 * 600 * 3], 600, 600).unwrap());
        let page = OcrPage::from(Arc::clone(&raster));
        let first = page.encoded_async().await.unwrap();
        assert!(raster.is_encoded());
        let second = raster.encoded_png().unwrap();
        assert_eq!(first.as_ptr(), second.as_ptr());
        assert_eq!(page.held_bytes(), raster.rgb().len() + raster.encoded_len());
    }

    #[test]
    fn an_unencoded_raster_holds_only_its_pixels() {
        let raster = Arc::new(OcrRaster::from_rgb8(vec![1; 8 * 8 * 3], 8, 8).unwrap());
        assert_eq!(raster.encoded_len(), 0);
        assert_eq!(OcrPage::from(raster).held_bytes(), 8 * 8 * 3);
    }

    #[test]
    fn raster_rejects_mismatched_dimensions() {
        assert!(OcrRaster::from_rgb8(vec![0; 10], 2, 2).is_err());
        assert!(OcrRaster::from_rgb8(Vec::new(), 0, 0).is_err());
    }

    use crate::plugins::{OcrBackendType, Plugin};
    use async_trait::async_trait;
    use std::sync::Mutex;

    /// Records what each entry point received; `direct` selects a pixel-reading override.
    struct Recorder {
        direct: bool,
        encoded: Mutex<Vec<Vec<u8>>>,
        pixels: Mutex<Vec<Vec<u8>>>,
    }

    impl Plugin for Recorder {
        fn name(&self) -> &str {
            "recorder"
        }
        fn version(&self) -> String {
            "1".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl OcrBackend for Recorder {
        async fn process_image(&self, bytes: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            self.encoded.lock().unwrap().push(bytes.to_vec());
            Ok(ExtractedDocument::default())
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        async fn process_rgb_pixels(
            &self,
            raster: Arc<OcrRaster>,
            config: &OcrConfig,
        ) -> crate::Result<ExtractedDocument> {
            if self.direct {
                self.pixels.lock().unwrap().push(raster.rgb().to_vec());
                return Ok(ExtractedDocument::default());
            }
            let png = raster.encoded_png()?;
            self.process_image(png.as_slice(), config).await
        }
    }

    fn recorder(direct: bool) -> Recorder {
        Recorder {
            direct,
            encoded: Mutex::default(),
            pixels: Mutex::default(),
        }
    }

    /// A backend that does not override `process_rgb_pixels` (every plugin) still receives encoded
    /// bytes that decode to exactly the raster's pixels.
    #[tokio::test]
    async fn default_process_rgb_pixels_hands_a_plugin_the_encoded_raster() {
        struct Plugin1(Recorder);
        impl Plugin for Plugin1 {
            fn name(&self) -> &str {
                "plain"
            }
            fn version(&self) -> String {
                "1".to_string()
            }
            fn initialize(&self) -> crate::Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> crate::Result<()> {
                Ok(())
            }
        }
        #[async_trait]
        impl OcrBackend for Plugin1 {
            async fn process_image(&self, bytes: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
                self.0.process_image(bytes, config).await
            }
            fn supports_language(&self, _: &str) -> bool {
                true
            }
            fn backend_type(&self) -> OcrBackendType {
                OcrBackendType::Custom
            }
        }
        let rgb: Vec<u8> = (0..6 * 3 * 3).map(|byte| (byte * 7) as u8).collect();
        let raster = Arc::new(OcrRaster::from_rgb8(rgb.clone(), 6, 3).unwrap());
        let backend = Plugin1(recorder(false));
        OcrPage::Raster(Arc::clone(&raster))
            .read(&backend, &OcrConfig::default())
            .await
            .unwrap();
        let received = backend.0.encoded.lock().unwrap();
        assert_eq!(received.len(), 1);
        let decoded = image::load_from_memory(&received[0]).unwrap().to_rgb8();
        assert_eq!(decoded.as_raw(), &rgb, "the plugin must see the raster's exact pixels");
    }

    /// A pixel-reading backend never triggers the PNG encode.
    #[tokio::test]
    async fn direct_backend_reads_pixels_without_encoding() {
        let raster = Arc::new(OcrRaster::from_rgb8(vec![9; 5 * 5 * 3], 5, 5).unwrap());
        let backend = recorder(true);
        OcrPage::Raster(Arc::clone(&raster))
            .read(&backend, &OcrConfig::default())
            .await
            .unwrap();
        assert_eq!(backend.pixels.lock().unwrap().len(), 1);
        assert!(backend.encoded.lock().unwrap().is_empty());
        assert!(!raster.is_encoded(), "a direct read must not encode the page");
    }
}
