//! Push button captions: page text that lives in widget appearances, not in page content.
//!
//! Captions join a page after its layout is read. Headings, columns and tables are
//! therefore the ones the page content alone gives. Nor do they change what OCR routing
//! or annotation recovery concludes about a page: see [`page_takes_captions`]. ~keep

use xberg_native_pdf::layout::TextSpan;
use xberg_native_pdf::optional_content::ExcludedLayers;

use super::text::{PageMarginFractions, baseline_is_inside_page_margins};
use crate::core::config::ExtractionConfig;

/// The captions of a page that lie inside its margins, from the top of the page down.
///
/// `printed` returns the page text already read; a caption it prints at its button is left out.
pub(crate) fn page_captions<P: AsRef<[TextSpan]>>(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    (page_bottom, page_top): (f32, f32),
    margins: PageMarginFractions,
    excluded_layers: &ExcludedLayers,
    printed: impl FnOnce() -> P,
) -> Vec<TextSpan> {
    let mut captions = doc.push_button_captions_with_layers(page_index, excluded_layers, printed);
    captions.retain(|caption| {
        let middle = caption.bbox.y + caption.bbox.height / 2.0;
        baseline_is_inside_page_margins(middle, page_bottom, page_top, margins)
    });
    captions.sort_by(|a, b| b.bbox.y.total_cmp(&a.bbox.y).then(a.bbox.x.total_cmp(&b.bbox.x)));
    captions
}

/// [`page_captions`] for a caller that has not read the page's bounds.
#[cfg(feature = "layout-detection")]
pub(crate) fn page_captions_of(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    margins: PageMarginFractions,
    printed: &[TextSpan],
) -> crate::pdf::error::Result<Vec<TextSpan>> {
    let bounds = super::text::page_vertical_bounds(doc, page_index)?;
    Ok(page_captions(
        doc,
        page_index,
        bounds,
        margins,
        &ExcludedLayers::new(),
        || printed,
    ))
}

/// Whether a page that reads `content` may read `captioned`, the same text with its captions.
///
/// A page with no text of its own stays empty, so that OCR and annotation recovery still see
/// an empty page. Captions never change what the language check or the rule for a layer of one
/// symbol concludes, and where `config` routes single pages to OCR they never change the verdict
/// of the quality gate. ~keep
pub(crate) fn page_takes_captions(content: &str, captioned: &str, config: Option<&ExtractionConfig>) -> bool {
    let has_text = content
        .chars()
        .any(|c| !c.is_whitespace() && !xberg_native_pdf::is_lost_glyph_marker(c));
    has_text && keeps_ocr_verdicts(content, captioned, config)
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn keeps_ocr_verdicts(content: &str, captioned: &str, config: Option<&ExtractionConfig>) -> bool {
    use crate::core::config::{OcrMode, TextLayerImagePolicy};
    use crate::extractors::pdf::layer_holds_no_text;
    use crate::extractors::pdf::ocr::{evaluate_native_text_for_ocr, scan_text_plausibility};

    let thresholds = config
        .and_then(|config| config.ocr.as_ref())
        .and_then(|ocr| ocr.quality_thresholds.clone())
        .unwrap_or_default();
    let language = |text: &str| {
        let scan = scan_text_plausibility(text, None, Some(1), &thresholds);
        (scan.implausible.is_empty(), scan.judged > 0)
    };
    let routes_pages = config.is_some_and(|config| {
        config.ocr_mode != OcrMode::Disabled
            && (super::text::page_boundaries_required(config)
                || config
                    .images
                    .as_ref()
                    .is_some_and(|images| images.text_layer_image_policy != TextLayerImagePolicy::Extract))
    });
    let fails = |text: &str| evaluate_native_text_for_ocr(text, Some(1), &thresholds).fallback;
    // The symbol layer rule needs page boundaries only, which `pages` alone also gives. ~keep
    language(content) == language(captioned)
        && layer_holds_no_text(content) == layer_holds_no_text(captioned)
        && (!routes_pages || fails(content) == fails(captioned))
}

#[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
fn keeps_ocr_verdicts(_content: &str, _captioned: &str, _config: Option<&ExtractionConfig>) -> bool {
    true
}

/// Write each caption on a line of its own, after the line that reads the text above its box.
///
/// Nothing is written when [`page_takes_captions`] refuses the result.
///
/// `spans` are the spans `text` was assembled from, in the order it reads them. No line
/// of `text` is split or changed. ~keep
pub(crate) fn insert_into_text(
    text: &mut String,
    captions: &[TextSpan],
    spans: &[TextSpan],
    config: Option<&ExtractionConfig>,
) {
    if captions.is_empty() {
        return;
    }
    let content = text.clone();
    // Once for all captions: a span that `text` does not hold as written is searched to its end. ~keep
    let ends = read_ends(text, spans);
    let mut places: Vec<(usize, &str)> = captions
        .iter()
        .map(|caption| {
            let read = anchor(spans, caption).map_or(0, |index| ends[index]);
            (line_end(text, read), caption.text.as_str())
        })
        .collect();
    // A stable sort keeps the order of captions that share a place. ~keep
    places.sort_by_key(|&(at, _)| at);
    for &(at, line) in places.iter().rev() {
        if text.is_empty() {
            text.push_str(line);
        } else if at == 0 {
            text.insert_str(0, &format!("{line}\n"));
        } else {
            text.insert_str(at, &format!("\n{line}"));
        }
    }
    if !page_takes_captions(&content, text, config) {
        *text = content;
    }
}

/// The span nearest above the caption, one that shares its column before any other.
fn anchor(spans: &[TextSpan], caption: &TextSpan) -> Option<usize> {
    let area = &caption.bbox;
    let middle = area.y + area.height / 2.0;
    let apart = |span: &TextSpan| span.bbox.x >= area.x + area.width || span.bbox.x + span.bbox.width <= area.x;
    spans
        .iter()
        .enumerate()
        .filter(|(_, span)| span.bbox.y + span.bbox.height / 2.0 >= middle)
        .min_by(|(_, a), (_, b)| apart(a).cmp(&apart(b)).then(a.bbox.y.total_cmp(&b.bbox.y)))
        .map(|(index, _)| index)
}

/// For each span, how far into `text` the spans up to it are read.
fn read_ends(text: &str, spans: &[TextSpan]) -> Vec<usize> {
    let mut read = 0;
    spans
        .iter()
        .map(|span| {
            let words = span.text.trim();
            if let Some(found) = text[read..].find(words) {
                read += found + words.len();
            }
            read
        })
        .collect()
}

/// Where the line that holds byte `read` of `text` ends, or 0 when nothing is read.
fn line_end(text: &str, read: usize) -> usize {
    if read == 0 {
        return 0;
    }
    text[read..].find('\n').map_or(text.len(), |end| read + end)
}

#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod tests {
    use super::page_takes_captions;
    use crate::core::config::{ExtractionConfig, PageConfig};

    #[test]
    fn captions_do_not_give_words_to_a_layer_of_one_symbol() {
        let content = "? ?? ??? ???? ????? ?????? ??????? ????????\n".repeat(4);
        let captioned = format!("{content}Print page\nGo back home");
        // `pages` alone gives page boundaries, so the symbol layer rule runs with no `ocr` block.
        let config = ExtractionConfig {
            pages: Some(PageConfig::default()),
            ..Default::default()
        };
        assert!(!page_takes_captions(&content, &captioned, Some(&config)));
    }
}
