//! The native engine's [`ResourceLimits`] for one extraction, derived from [`SecurityLimits`].

use xberg_native_pdf::ResourceLimits;

use crate::cancellation::CancellationToken;
use crate::core::config::ExtractionConfig;
use crate::extractors::security::SecurityLimits;

/// Native limits under `security`. A value the caller left at its default keeps the engine's own:
/// the default `max_content_size` is below the engine's decode bound, so applying it would drop
/// text from large documents (GH#1754).
///
/// The engine is interrupted by `cancel` only, not by its time limit: a time limit keeps the
/// pages already read.
pub(crate) fn native_limits(security: Option<&SecurityLimits>, cancel: Option<&CancellationToken>) -> ResourceLimits {
    let mut limits = ResourceLimits::default();
    if let Some(token) = cancel {
        let token = token.clone();
        limits = limits.with_interrupt(move || token.is_cancelled());
    }
    let Some(security) = security else {
        return limits;
    };
    // The engine reads `0` as "no bound", so a zero here must stay the tightest bound.
    let ratio = u32::try_from(security.max_compression_ratio).unwrap_or(u32::MAX).max(1);
    limits = limits.with_max_decompression_ratio(ratio);
    if security.max_content_size != SecurityLimits::default().max_content_size {
        let bytes = security.max_content_size.max(1);
        limits = limits.with_max_decompressed_size(bytes).with_max_image_bytes(bytes);
    }
    limits
}

/// [`native_limits`] for the extraction `config` describes.
pub(crate) fn config_native_limits(config: &ExtractionConfig) -> ResourceLimits {
    let limits = native_limits(config.security_limits.as_ref(), config.runtime.cancel_token.as_ref());
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    if let Some(work) = config.runtime.added_page_work.clone() {
        return limits.with_render_work(work);
    }
    limits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(limits: &ResourceLimits) -> (usize, u32, usize, u32, usize, u32, u64) {
        (
            limits.max_decompressed_size,
            limits.max_decompression_ratio,
            limits.max_operators,
            limits.max_form_depth,
            limits.max_image_bytes,
            limits.max_canvas_edge,
            limits.max_canvas_pixels,
        )
    }

    #[test]
    fn unset_and_default_security_limits_keep_the_engine_defaults() {
        let defaults = fields(&ResourceLimits::default());
        assert_eq!(fields(&native_limits(None, None)), defaults);
        assert!(native_limits(None, None).interrupt.is_none());
        assert_eq!(fields(&native_limits(Some(&SecurityLimits::default()), None)), defaults);
    }

    #[test]
    fn a_changed_content_size_bounds_streams_and_images() {
        let security = SecurityLimits {
            max_content_size: 1024,
            ..Default::default()
        };
        let limits = native_limits(Some(&security), None);
        assert_eq!(limits.max_decompressed_size, 1024);
        assert_eq!(limits.max_image_bytes, 1024);
        assert_eq!(
            limits.max_saved_clip_bytes,
            ResourceLimits::default().max_saved_clip_bytes,
            "nested clips are no content"
        );
        assert_eq!(limits.max_decompression_ratio, 100);
    }

    #[test]
    fn the_compression_ratio_is_carried_and_zero_does_not_disable_it() {
        for (configured, expected) in [(7, 7), (0, 1)] {
            let security = SecurityLimits {
                max_compression_ratio: configured,
                ..Default::default()
            };
            assert_eq!(native_limits(Some(&security), None).max_decompression_ratio, expected);
        }
    }

    #[test]
    fn a_cancelled_token_stops_the_engine_and_a_live_one_does_not() {
        let token = CancellationToken::new();
        let limits = native_limits(None, Some(&token));
        let interrupt = limits.interrupt.expect("a token installs an interrupt");
        assert!(!interrupt());
        token.cancel();
        assert!(interrupt());
    }

    #[test]
    fn the_extraction_config_supplies_the_limits_and_the_token() {
        let token = CancellationToken::new();
        token.cancel();
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime {
                cancel_token: Some(token),
                ..Default::default()
            },
            security_limits: Some(SecurityLimits {
                max_content_size: 1024,
                ..Default::default()
            }),
            ..Default::default()
        };

        let limits = config_native_limits(&config);

        assert_eq!(limits.max_decompressed_size, 1024);
        assert!(limits.interrupt.expect("a token installs an interrupt")());
    }

    /// One page showing `Hello limits`, its content stream padded and held as FlateDecode.
    #[cfg(any(feature = "tokio-runtime", feature = "heuristics"))]
    fn compressed_text_pdf() -> Vec<u8> {
        use std::io::Write as _;

        use lopdf::{Object, Stream, dictionary};

        let mut content = b"BT /F1 12 Tf 72 720 Td (Hello limits) Tj ET".to_vec();
        content.resize(4096, b'\n');
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&content).expect("compress the content stream");
        let encoded = encoder.finish().expect("finish the content stream");

        let mut pdf = lopdf::Document::with_version("1.7");
        let pages = pdf.new_object_id();
        let font = pdf.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
        });
        let contents = pdf.add_object(Stream::new(dictionary! { "Filter" => "FlateDecode" }, encoded));
        let page = pdf.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Contents" => contents,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        });
        pdf.objects.insert(
            pages,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }),
        );
        let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        pdf.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).expect("write the PDF");
        bytes
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn a_lowered_compression_ratio_reaches_the_native_extraction() {
        use crate::extractors::PdfExtractor;
        use crate::plugins::InternalDocumentExtractor as _;

        async fn content(pdf: &[u8], max_compression_ratio: usize) -> String {
            let config = ExtractionConfig {
                ocr_mode: crate::OcrMode::Disabled,
                security_limits: Some(SecurityLimits {
                    max_compression_ratio,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let internal = PdfExtractor::new()
                .extract_content(pdf, "application/pdf", &config)
                .await
                .expect("the extraction must succeed");
            crate::extraction::derive::derive_extraction_result(
                internal,
                true,
                crate::core::config::OutputFormat::Plain,
            )
            .content
        }

        let pdf = compressed_text_pdf();

        let default_ratio = SecurityLimits::default().max_compression_ratio;
        assert_eq!(content(&pdf, default_ratio).await.trim(), "Hello limits");
        assert_eq!(content(&pdf, 2).await.trim(), "");
    }

    #[cfg(feature = "heuristics")]
    #[test]
    fn a_lowered_compression_ratio_reaches_structured_rasterization() {
        use crate::engine::structured::rasterize::{RasterizeError, RasterizeOptions, render_all_pages};

        let pdf = compressed_text_pdf();

        let render = |security: &SecurityLimits| {
            render_all_pages(
                pdf.clone().into(),
                "application/pdf",
                72,
                security,
                &RasterizeOptions::default(),
                &CancellationToken::new(),
            )
        };

        let pages = render(&SecurityLimits::default()).expect("the default ratio admits the content stream");
        assert_eq!(pages.len(), 1);

        let security = SecurityLimits {
            max_compression_ratio: 2,
            ..Default::default()
        };
        let refused = render(&security);
        assert!(
            matches!(&refused, Err(RasterizeError::Pdf(message)) if message.starts_with("failed to render page 1:")),
            "{:?}",
            refused.map(|pages| pages.len())
        );
    }
}
