//! Serialization boundary for page-local layout inference on Temporal workers.

use std::cell::RefCell;
use std::future::Future;
use std::ops::RangeInclusive;

use bytes::Bytes;
use serde::{Deserialize, Serialize};

use super::layout_runner::{LayoutForMarkdownOptional, maybe_run_layout_for_markdown_with_pages};
use super::{PdfSource, enforce_page_limit_with, native_page_count};
use crate::core::config::{ExtractionConfig, PdfBackend, acceleration::AccelerationConfig, layout::LayoutStrategy};
use crate::core::layout_pages::LayoutPageSelection;
use crate::pdf::structure::types::{LayoutHint, PageLayoutResult};
use crate::types::ProcessingWarning;
use crate::{Result, XbergError};

#[derive(Debug, Serialize, Deserialize)]
struct PageLayout {
    width: u32,
    height: u32,
    pixels: Bytes,
    geometry: PageLayoutResult,
    hints: Vec<LayoutHint>,
    detection: crate::layout::DetectionResult,
    rendered: bool,
}

/// Serializable output for one contiguous page range. Page numbers are one based.
#[doc(hidden)]
#[derive(Debug, Serialize, Deserialize)]
pub struct PdfLayoutRange {
    first_page: u32,
    pages: Vec<PageLayout>,
    acceleration: Option<AccelerationConfig>,
    warnings: Vec<ProcessingWarning>,
}

tokio::task_local! {
    static PREPARED_LAYOUT: RefCell<Option<LayoutForMarkdownOptional>>;
}

pub(super) fn take_prepared_layout() -> Option<LayoutForMarkdownOptional> {
    PREPARED_LAYOUT
        .try_with(|layout| layout.borrow_mut().take())
        .ok()
        .flatten()
}

/// Select large native PDFs that apply the layout model to every page.
pub(crate) fn distributed_page_count(content: &[u8], config: &ExtractionConfig) -> Result<Option<u32>> {
    if config.force_ocr
        || !config.use_layout_for_markdown
        || config
            .layout
            .as_ref()
            .is_none_or(|layout| layout.strategy != LayoutStrategy::Always)
        || config
            .pdf_options
            .as_ref()
            .is_some_and(|options| options.backend != PdfBackend::Native)
    {
        return Ok(None);
    }
    let content = PdfSource::Borrowed(content);
    let count = native_page_count(&content);
    enforce_page_limit_with(&content, config, || count)?;
    Ok(count
        .and_then(|count| u32::try_from(count).ok())
        .filter(|count| *count >= 24))
}

/// Run the native layout prepass on one page range of the immutable source PDF.
#[doc(hidden)]
pub async fn scan_range(
    content: Bytes,
    config: &ExtractionConfig,
    range: RangeInclusive<u32>,
) -> Result<Option<PdfLayoutRange>> {
    let first_page = *range.start();
    if first_page == 0 || range.is_empty() {
        return Err(XbergError::validation("invalid PDF layout range"));
    }
    let count = (*range.end() - first_page + 1) as usize;
    let selection = LayoutPageSelection::new(range.collect());
    let (images, geometry, hints, detections, _, warning, acceleration, mut warnings, rendered) =
        maybe_run_layout_for_markdown_with_pages(content, config, Some(&selection)).await;
    let (Some(images), Some(geometry), Some(hints), Some(detections)) = (images, geometry, hints, detections) else {
        return Ok(None);
    };
    let pages: Vec<_> = images
        .into_iter()
        .zip(geometry)
        .zip(hints)
        .zip(detections)
        .zip(rendered)
        .skip(first_page as usize - 1)
        .take(count)
        .map(|((((image, geometry), hints), detection), rendered)| PageLayout {
            width: image.width(),
            height: image.height(),
            pixels: image.into_raw().into(),
            geometry,
            hints,
            detection,
            rendered,
        })
        .collect();
    if pages.len() != count {
        return Err(XbergError::validation(
            "PDF layout range does not cover the requested pages",
        ));
    }
    warnings.extend(warning);
    Ok(Some(PdfLayoutRange {
        first_page,
        pages,
        acceleration,
        warnings,
    }))
}

pub(crate) async fn with_precomputed_ranges<T>(
    ranges: Vec<PdfLayoutRange>,
    future: impl Future<Output = Result<T>>,
) -> Result<T> {
    let mut layout: LayoutForMarkdownOptional = (
        Some(Vec::new()),
        Some(Vec::new()),
        Some(Vec::new()),
        Some(Vec::new()),
        None,
        None,
        None,
        Vec::new(),
        Vec::new(),
    );
    let (Some(images), Some(geometry), Some(hints), Some(detections), _, _, acceleration, warnings, rendered) =
        &mut layout
    else {
        unreachable!("the distributed layout vectors are initialized above");
    };
    for range in ranges {
        if range.first_page as usize != images.len() + 1 || range.pages.is_empty() {
            return Err(XbergError::validation("PDF layout ranges are missing or out of order"));
        }
        if acceleration.is_none() {
            *acceleration = range.acceleration;
        }
        warnings.extend(range.warnings);
        for page in range.pages {
            let image = image::RgbImage::from_raw(page.width, page.height, page.pixels.to_vec())
                .ok_or_else(|| XbergError::validation("invalid PDF layout raster"))?;
            images.push(image);
            geometry.push(page.geometry);
            hints.push(page.hints);
            detections.push(page.detection);
            rendered.push(page.rendered);
        }
    }
    PREPARED_LAYOUT.scope(RefCell::new(Some(layout)), future).await
}
