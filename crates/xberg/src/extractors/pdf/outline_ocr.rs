use super::extraction::OutlinedPages;
use crate::core::config::ExtractionConfig;
use crate::pdf::structure::constants::RUNNING_MARGIN_BAND_FRACTION;
use crate::types::{PageBoundary, Table};
use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::elements::{PathContent, PathOperation};
use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::layout::TextSpan;

#[path = "outline_ocr/uncovered.rs"]
mod uncovered;

const MAX_NATIVE_NONSPACE: usize = 200;
/// A page with fewer rows of uncovered marks holds a logo, a title or a caption, not a text to read.
const MIN_UNCOVERED_ROWS: usize = 3;
/// The least weight of marks that is a text, whatever the native layer holds: three rows of 16.
const MIN_UNCOVERED_MARKS: usize = 48;
const MIN_MARKS_PER_NATIVE_CHARACTER: usize = 2;

// An outlined 12 pt serif row costs about 1600 operators and 55 KiB; the budget holds a dense page of rows.
// At about 35 bytes an operator, the million operators of the limit below are about 35 MB: the byte
// budget keeps that much with room.
// The operator limit equals the cap of the parser, which clamps any larger value. ~keep
const MAX_PAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_PAGE_OPERATORS: usize = 1_000_000;
const MIN_CONTOURS_PER_ROW: usize = 16;
const MIN_PROSE_ROWS: usize = 3;
const MIN_CONTOURS_PER_NATIVE_CHARACTER: usize = 2;
const MIN_ROW_WIDTH_IN_HEIGHTS: f32 = 12.0;
const BODY_CONTOUR_WIDTH_PT: std::ops::RangeInclusive<f32> = 1.0..=18.0;
const BODY_CONTOUR_HEIGHT_PT: std::ops::RangeInclusive<f32> = 4.0..=18.0;
const MAX_CLUSTER_PAIR_CHECKS: usize = 4_000_000;
const CLUSTER_GRID_PT: f32 = 20.0;
const TOUCH_SLACK_PT: f32 = 0.25;

/// Whether this run looks for outlined pages at all, before any page is read. The search does not wait
/// for an empty text layer: a scan with a thin layer is the page it looks for, and a default config
/// reads it when an automatic OCR backend is registered. ~keep
pub(super) fn requested(config: &ExtractionConfig) -> bool {
    !(config.effective_disable_ocr()
        || config.requests_scanned_pages()
        || config.ocr_mode.forces_all()
        || config.requested_ocr_pages().is_some()
        || config.ocr_near_empty_fallback == Some(false))
        && (config.ocr.is_some() || crate::plugins::registry::automatic_ocr_backend_is_registered(config.plugins()))
}

pub(super) fn candidates(
    doc: &PdfDocument,
    config: &ExtractionConfig,
    text: &str,
    boundaries: &[PageBoundary],
    tables: &[Table],
) -> OutlinedPages {
    let automatic = requested(config);
    let forced_pages = config.requested_ocr_pages();
    if config.effective_disable_ocr() || config.ocr_mode.forces_all() || (!automatic && forced_pages.is_none()) {
        return OutlinedPages::default();
    }
    let mut raster = super::ocr::VisibleRasterProof::new(config);
    let max_bytes = super::ocr::preview_byte_limit(config);
    let page_wide_only = only_page_wide_pictures_count(config);
    let mut admission = super::ocr::PageAdmission::new(config);
    let mut pages = OutlinedPages::default();
    let mut unchecked = 0;
    let work = config.runtime.added_page_work.as_deref();
    if let Some(work) = work {
        work.open(doc.page_count().unwrap_or(boundaries.len()));
    }
    for boundary in boundaries {
        if config
            .runtime
            .cancel_token
            .as_ref()
            .is_some_and(|token| token.is_cancelled())
        {
            break;
        }
        let Some(page_text) = text.get(boundary.byte_start..boundary.byte_end) else {
            continue;
        };
        let nonspace = page_text
            .chars()
            .filter(|c| !c.is_whitespace())
            .take(MAX_NATIVE_NONSPACE + 1)
            .count();
        let page = boundary.page_number;
        let Some(index) = page.checked_sub(1).map(|page| page as usize) else {
            continue;
        };
        let selected = automatic || forced_pages.as_ref().is_some_and(|pages| pages.contains(&page));
        if !selected || nonspace == 0 {
            continue;
        }
        let (body, text_only_in_margins) = native_text_layout(doc, index)
            .map_or((None, false), |(body, text_only_in_margins)| {
                (Some(body), text_only_in_margins)
            });
        let (allowance, margin_only) = native_allowance(body, nonspace);
        let covered_picture = crate::pdf::scan_detect::text_under_full_page_picture(doc, index)
            && raster.has_prose_picture_covering_text(doc, index);
        if covered_picture {
            pages.covered_layer.push(page);
            continue;
        }
        let drawn = drawn_prose_rows(doc, index);
        if drawn && native_layer_covered(doc, index, config, text_only_in_margins) {
            pages.covered_layer.push(page);
            continue;
        }
        if !automatic {
            continue;
        }
        // An opted-in white heading can sit below the running margin on a
        // page whose body is drawn. Keep only the proven visible native rows
        // when OCR reads that drawing, just as for a margin-only layer.
        if nonspace <= MAX_NATIVE_NONSPACE
            && super::keeps_white_text(config)
            && !text_only_in_margins
            && drawn
            && has_only_white_native_body(doc, index)
            && let Some(visible) = visible_margin_lines(doc, index, config, page_text)
        {
            pages.margin_only.push(page);
            pages.visible_margin_layers.insert(page, visible);
            continue;
        }
        // The visibility proof applies on both sides of the thin-layer limit.
        // Otherwise a short mixed header/footer can restore its covered rows.
        if text_only_in_margins
            && drawn
            && let Some(visible) = visible_margin_lines(doc, index, config, page_text)
        {
            pages.margin_only.push(page);
            pages.visible_margin_layers.insert(page, visible);
            continue;
        }
        if nonspace > MAX_NATIVE_NONSPACE {
            // A long layer may still not be the text of the page: when it paints nothing and the page is one
            // picture of prose, only the hidden-layer probe judges it. The band rule would keep its lines
            // beside the picture's words, so those pages never enter the margin-only list. A layer of only
            // symbols has its own read route and is left to it. ~keep
            if !super::layer_holds_no_text(page_text)
                && doc.page_image_handles(index).is_ok_and(|handles| !handles.is_empty())
                && super::ocr::VisibleRasterProof::paints_no_text(doc, index)
                && raster.has_prose_picture(doc, index)
            {
                pages.long_hidden_layer.push(page);
            }
            continue;
        }
        let outlined = outline_rows(doc, index, allowance, margin_only).is_some_and(|rows| rows >= MIN_PROSE_ROWS);
        let stroked = !outlined && stroke_rows(doc, index, allowance).is_some_and(|rows| rows >= MIN_PROSE_ROWS);
        // A page of one picture of prose under a thin text layer, whether that layer is a running header,
        // a footer or a hidden sidecar, keeps its prose only if OCR reads the picture. The raster proof
        // judges the picture and refuses it when text that paints lies on its ink. An outlined or
        // stroked-lettering page qualifies without the picture, so it does not spend the pixel budget
        // that the raster proof shares between the pages. ~keep
        // A layer that paints nothing is judged first by the hidden-layer probe; the band rule reads
        // only a page the probe leaves, and puts each hidden line that the read lacks before it once. ~keep
        let scan = !outlined && !stroked && raster.has_prose_picture(doc, index);
        let hidden = scan && super::ocr::VisibleRasterProof::paints_no_text(doc, index);
        let added = !(outlined || stroked || scan);
        let hidden = if added {
            // The picture of an added page can hold the rows of a table that its text layer holds too. Such a page
            // keeps its text layer, so no table prints twice. ~keep
            if tables.iter().any(|table| table.page_number == page) {
                continue;
            }
            // The pages below are those the checks above leave: the measure of uncovered marks only adds, so it
            // is the part that gives way to the time limit. ~keep
            if limit_is_close(config) {
                unchecked += 1;
                continue;
            }
            let admitted = work.is_some_and(|work| {
                admission.admits(doc, index)
                    && work.check(index, || added_page(doc, index, max_bytes, allowance, page_wide_only))
            });
            if !admitted {
                continue;
            }
            super::ocr::VisibleRasterProof::paints_no_text(doc, index)
        } else {
            hidden
        };
        if added {
            pages.uncovered.push(page);
        }
        if added && !hidden {
            pages.textless.push(page);
        }
        if margin_only || hidden {
            pages.margin_only.push(page);
        } else {
            pages.sparse_body.push(page);
        }
        if hidden {
            pages.hidden_layer.push(page);
        }
    }
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    if let Some(token) = config.runtime.cancel_token.as_ref().filter(|_| unchecked > 0) {
        token.note_stage_cut();
    }
    pages.unchecked = unchecked;
    pages
}

/// Marks the pages whose painted text layer is mostly hidden under later paint and that hold a native
/// table, so a covered table is never printed as visible content. ~keep
pub(super) fn mark_covered_table_pages(
    pages: &mut OutlinedPages,
    doc: &PdfDocument,
    config: &ExtractionConfig,
    tables: &[crate::types::Table],
) {
    if config.effective_disable_ocr() {
        return;
    }
    let force_all = config.ocr_mode.forces_all();
    let forced_pages = config.requested_ocr_pages();
    // ScannedPages has its own page selector, but a covered native table must also
    // be checked when that automatic OCR route is enabled.
    let scanned = config.requests_scanned_pages()
        && config.ocr_near_empty_fallback != Some(false)
        && (config.ocr.is_some() || crate::plugins::registry::automatic_ocr_backend_is_registered(config.plugins()));
    if !force_all && forced_pages.is_none() && !requested(config) && !scanned {
        return;
    }
    let cancelled = || {
        config
            .runtime
            .cancel_token
            .as_ref()
            .is_some_and(|token| token.is_cancelled())
    };
    let limit = super::ocr::preview_byte_limit(config);
    let mut table_pages: Vec<u32> = tables
        .iter()
        .map(|table| table.page_number)
        .filter(|page| *page > 0)
        .collect();
    table_pages.sort_unstable();
    table_pages.dedup();
    for page in table_pages {
        if (!force_all && forced_pages.as_ref().is_some_and(|pages| !pages.contains(&page)))
            || pages.covered_layer.contains(&page)
            || cancelled()
        {
            continue;
        }
        let Some(index) = page.checked_sub(1).map(|page| page as usize) else {
            continue;
        };
        let regions: Vec<xberg_native_pdf::geometry::Rect> = tables
            .iter()
            .filter(|table| table.page_number == page)
            .filter_map(|table| table.bounding_box)
            .map(|bbox| {
                xberg_native_pdf::geometry::Rect::new(
                    bbox.x0 as f32,
                    bbox.y0 as f32,
                    (bbox.x1 - bbox.x0) as f32,
                    (bbox.y1 - bbox.y0) as f32,
                )
            })
            .collect();
        let covered = if regions.is_empty() {
            super::ocr::native_page_layer_covered(doc, index, limit, &cancelled)
        } else {
            super::ocr::native_regions_covered(doc, index, limit, &cancelled, &regions)
                .into_iter()
                .any(|covered| covered)
        };
        if covered {
            pages.covered_layer.push(page);
        }
    }
    pages.covered_layer.sort_unstable();
    pages.covered_layer.dedup();
}

/// Whether a picture that covers only a part of a page is left out of the measure. The OCR of embedded
/// pictures reads such a picture by itself, and without an OCR block it does not send a page that has
/// native text to OCR. ~keep
fn only_page_wide_pictures_count(config: &ExtractionConfig) -> bool {
    cfg!(feature = "tokio-runtime") && (config.ocr.is_none() || config.runs_ocr_on_configured_embedded_images())
}

/// Whether the measure of uncovered marks finds a text on the page that the native layer does not
/// stand for. When `page_wide_only`, a picture counts only when it covers the page.
fn added_page(doc: &PdfDocument, index: usize, max_bytes: usize, allowance: usize, page_wide_only: bool) -> bool {
    let measure = |pictures| uncovered::measure(doc, index, max_bytes, pictures);
    let pictures = if page_wide_only {
        if measure(false).is_some_and(|ink| sends(ink, allowance)) {
            return true;
        }
        let pictures = page_wide_pictures(doc, index);
        if !pictures.present {
            return false;
        }
        Some(pictures)
    } else {
        None
    };
    measure(true).is_some_and(|polarities| {
        if sends(polarities, allowance) {
            return true;
        }
        let needed = required_uncovered_marks(allowance);
        uncovered::max_short_cell_marks(polarities) >= needed
            && pictures
                .unwrap_or_else(|| page_wide_pictures(doc, index))
                .isolatable
                .and_then(|image| uncovered::visible_short_cell_image_marks(doc, index, max_bytes, image))
                .is_some_and(|marks| marks >= needed)
    })
}

#[derive(Default)]
struct PageWidePictures {
    present: bool,
    isolatable: Option<xberg_native_pdf::object::ObjectRef>,
}

/// Detect a full-page picture for the prose gate and the unique paint source for short cells.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn page_wide_pictures(doc: &PdfDocument, index: usize) -> PageWidePictures {
    let (Ok((left, bottom, right, top)), Ok(handles)) = (doc.get_page_media_box(index), doc.page_image_handles(index))
    else {
        return PageWidePictures::default();
    };
    let (width, height) = (f64::from(right - left), f64::from(top - bottom));
    let mut wide = handles
        .iter()
        .filter(|handle| !handle.is_mask())
        .filter(|handle| crate::pdf::native::images::covers_full_page(&handle.bbox, width, height));
    let Some(picture) = wide.next() else {
        return PageWidePictures::default();
    };
    PageWidePictures {
        present: true,
        isolatable: if wide.next().is_none() {
            picture.painted_object_reference()
        } else {
            None
        },
    }
}

/// Without the runtime no picture is read by itself, so each one counts already.
#[cfg(not(all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
fn page_wide_pictures(_: &PdfDocument, _: usize) -> PageWidePictures {
    PageWidePictures::default()
}

/// Whether an optional check must stop, so that it does not take the time that the result needs.
fn limit_is_close(config: &ExtractionConfig) -> bool {
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    {
        config
            .runtime
            .cancel_token
            .as_ref()
            .is_some_and(crate::cancellation::CancellationToken::past_half_of_time_limit)
    }
    #[cfg(not(all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    {
        let _ = config;
        false
    }
}

/// Whether one polarity has both text rows and enough marks to exceed the native layer's allowance.
fn sends(polarities: [uncovered::Uncovered; 2], allowance: usize) -> bool {
    let required_marks = required_uncovered_marks(allowance);
    polarities
        .into_iter()
        .any(|ink| ink.text_rows >= MIN_UNCOVERED_ROWS && ink.marks >= required_marks)
}

fn required_uncovered_marks(allowance: usize) -> usize {
    MIN_UNCOVERED_MARKS.max(allowance * MIN_MARKS_PER_NATIVE_CHARACTER)
}

/// Whether the page's painted native text leaves no visible glyph ink while drawn prose stays on the
/// page: the native layer was covered by later paint, so OCR must read the visible page and no route
/// may print the layer. ~keep
fn native_layer_covered(
    doc: &PdfDocument,
    index: usize,
    config: &ExtractionConfig,
    text_only_in_margins: bool,
) -> bool {
    let cancelled = || {
        config
            .runtime
            .cancel_token
            .as_ref()
            .is_some_and(|token| token.is_cancelled())
    };
    let limit = super::ocr::preview_byte_limit(config);
    if text_only_in_margins {
        // A visible margin word keeps the coverage proof from rejecting the layer.
        super::ocr::native_margin_layer_covered(doc, index, limit, super::keeps_white_text(config), &cancelled)
    } else {
        super::ocr::native_page_layer_covered(doc, index, limit, &cancelled)
    }
}

fn drawn_prose_rows(doc: &PdfDocument, index: usize) -> bool {
    visible_outline_rows(doc, index).is_some_and(|rows| rows >= MIN_PROSE_ROWS)
        || visible_stroke_rows(doc, index).is_some_and(|rows| rows >= MIN_PROSE_ROWS)
}

/// Preserve exact source rows when rendered evidence accounts for each original line
/// exactly once and proves covered rows to omit or opt-in white rows to retain.
fn visible_margin_lines(doc: &PdfDocument, index: usize, config: &ExtractionConfig, page_text: &str) -> Option<String> {
    let cancelled = || {
        config
            .runtime
            .cancel_token
            .as_ref()
            .is_some_and(|token| token.is_cancelled())
    };
    let (rows, kept_white) = super::ocr::native_margin_row_visibility(
        doc,
        index,
        super::ocr::preview_byte_limit(config),
        super::keeps_white_text(config),
        &cancelled,
    )?;
    visible_rows_in_source_order(&rows, page_text, kept_white)
}

/// Bind visibility to the native extractor's authoritative row order. Repeated
/// text is safe only when the complete ordered sequence agrees with the page.
fn visible_rows_in_source_order(rows: &[(String, bool)], page_text: &str, kept_white: bool) -> Option<String> {
    let mut source = page_text.lines().filter(|row| !row.trim().is_empty());
    let mut kept = Vec::new();
    let mut had_covered = false;
    for (native, visible) in rows {
        let row = source.next()?;
        if row.trim() != native.trim() {
            return None;
        }
        if *visible {
            kept.push(row);
        } else {
            had_covered = true;
        }
    }
    (source.next().is_none() && (had_covered || kept_white) && !kept.is_empty()).then(|| kept.join("\n"))
}

/// Rows of glyph-sized filled contours that lie on the page, regardless of where native glyphs stand:
/// a covered native layer leaves no ink, so its boxes must not hide the visible rows. ~keep
fn visible_outline_rows(doc: &PdfDocument, index: usize) -> Option<usize> {
    if doc.get_page_rotation(index).ok()? != 0 {
        return None;
    }
    let (left, bottom, right, top) = doc.get_page_media_box(index).ok()?;
    let page_bounds = Rect::new(left, bottom, right - left, top - bottom);
    let paths = doc.extract_bounded_page_filled_paths(index, MAX_PAGE_BYTES).ok()?;
    let contours = filled_contours(&paths);
    if contours.len() < MIN_CONTOURS_PER_ROW * MIN_PROSE_ROWS {
        return None;
    }
    let rows = visible_rows(contours, page_bounds);
    if rows >= MIN_PROSE_ROWS
        && !doc
            .bounded_page_local_read_passes(index, MAX_PAGE_BYTES, MAX_PAGE_OPERATORS, true)
            .unwrap_or(false)
    {
        return None;
    }
    Some(rows)
}

/// Rows of stroked letters on an upright page, regardless of native glyph boxes. ~keep
fn visible_stroke_rows(doc: &PdfDocument, index: usize) -> Option<usize> {
    if doc.get_page_rotation(index).ok()? != 0 {
        return None;
    }
    if doc.get_page_content_data(index).ok()?.len() > MAX_PAGE_BYTES {
        return None;
    }
    let (left, bottom, right, top) = doc.get_page_media_box(index).ok()?;
    let page_bounds = Rect::new(left, bottom, right - left, top - bottom);
    let marks: Vec<Rect> = doc
        .extract_paths(index)
        .ok()?
        .iter()
        .filter(|path| path.layer.is_none() && path.has_stroke() && !path.has_fill())
        .map(PathContent::rendered_bbox)
        .filter(|bounds| bounds.width.max(bounds.height) <= *BODY_CONTOUR_WIDTH_PT.end())
        .collect();
    let glyphs = stroke_glyphs(marks)?;
    if glyphs.len() < MIN_CONTOURS_PER_ROW * MIN_PROSE_ROWS {
        return None;
    }
    Some(visible_rows(glyphs, page_bounds))
}

fn visible_rows(contours: Vec<Rect>, page_bounds: Rect) -> usize {
    aligned_rows(contours)
        .into_iter()
        .filter(|(row, count)| {
            *count >= MIN_CONTOURS_PER_ROW
                && row.width >= MIN_ROW_WIDTH_IN_HEIGHTS * row.height
                && page_bounds.contains_rect(row)
        })
        .count()
}

/// The native text a page may hold before the ink must outweigh it, and whether the page holds visible
/// margin text only. A page with body text keeps its whole allowance; a page with margin text only
/// claims none, so that a running header does not raise the ink the page needs. A page whose spans
/// cannot be read is judged by its whole text. ~keep
fn native_allowance(body: Option<usize>, nonspace: usize) -> (usize, bool) {
    let body = body.unwrap_or(nonspace);
    (if body == 0 { 0 } else { nonspace }, body == 0)
}

/// Non-space characters of the page's own text: spans that are not artifact-typed and do not lie
/// wholly inside the top or bottom margin band. Text the reader cannot see counts as the page's own
/// wherever it sits, so a page whose margin holds only hidden text is not margin-only: OCR cannot
/// read that text, so that page keeps the check that the OCR read holds every native line. `None`
/// when the page cannot be read or has no spans.
fn native_text_layout(doc: &PdfDocument, index: usize) -> Option<(usize, bool)> {
    let (_, bottom, _, top) = doc.get_page_media_box(index).ok()?;
    let spans = doc.extract_spans_shared(index).ok()?;
    if spans.is_empty() {
        return None;
    }
    let band = (top - bottom) * RUNNING_MARGIN_BAND_FRACTION;
    let body = nonspace(
        own_spans(&spans).filter(|span| span.bbox.y < top - band && span.bbox.y + span.bbox.height > bottom + band),
    );
    let text_only_in_margins = body == 0;
    let body = if text_only_in_margins && hides_text(doc, index, &spans) {
        nonspace(own_spans(&spans))
    } else {
        body
    };
    Some((body, text_only_in_margins))
}

#[cfg(test)]
fn body_nonspace(doc: &PdfDocument, index: usize) -> Option<usize> {
    native_text_layout(doc, index).map(|(body, _)| body)
}

/// Whether the page's own text outside the running bands is entirely white.
/// The row-visibility proof still decides which of those rows actually survive.
fn has_only_white_native_body(doc: &PdfDocument, index: usize) -> bool {
    let Ok((_, bottom, _, top)) = doc.get_page_media_box(index) else {
        return false;
    };
    let Ok(spans) = doc.extract_spans_shared(index) else {
        return false;
    };
    let band = (top - bottom) * RUNNING_MARGIN_BAND_FRACTION;
    let mut body = own_spans(&spans)
        .filter(|span| {
            !span.text.trim().is_empty() && span.bbox.y < top - band && span.bbox.y + span.bbox.height > bottom + band
        })
        .peekable();
    body.peek().is_some() && body.all(|span| span.color.is_white())
}

/// Spans that are not artifact-typed.
fn own_spans(spans: &[TextSpan]) -> impl Iterator<Item = &TextSpan> {
    spans.iter().filter(|span| span.artifact_type.is_none())
}

fn nonspace<'a>(spans: impl Iterator<Item = &'a TextSpan>) -> usize {
    spans
        .map(|span| span.text.chars().filter(|c| !c.is_whitespace()).count())
        .sum()
}

/// Whether the page holds non-artifact text that paints nothing: white text, or text in render mode 3
/// or 7. The painting read leaves out the render-mode text and reads white text under the same rule,
/// so its shorter count shows that text.
fn hides_text(doc: &PdfDocument, index: usize, spans: &[TextSpan]) -> bool {
    own_spans(spans).any(|span| span.color.is_white())
        || doc
            .extract_painting_spans(index)
            .is_ok_and(|painting| nonspace(own_spans(&painting)) < nonspace(own_spans(spans)))
}

/// The rows of outlined text on the page. A page with margin text only has its strict read follow a form
/// that paints, because a running header drawn as a rule, a logo or a fill adds no glyph-sized fill and so
/// no row; every other page keeps the strict read that stops at such a form. ~keep
fn outline_rows(doc: &PdfDocument, index: usize, native_nonspace: usize, margin_only: bool) -> Option<usize> {
    if doc.get_page_rotation(index).ok()? != 0 {
        return None;
    }
    let (left, bottom, right, top) = doc.get_page_media_box(index).ok()?;
    let page_bounds = Rect::new(left, bottom, right - left, top - bottom);
    let paths = doc.extract_bounded_page_filled_paths(index, MAX_PAGE_BYTES).ok()?;
    let contours = filled_contours(&paths);
    let min_contours = (MIN_CONTOURS_PER_ROW * MIN_PROSE_ROWS).max(native_nonspace * MIN_CONTOURS_PER_NATIVE_CHARACTER);
    if contours.len() < min_contours {
        return None;
    }

    let rows = clear_rows(doc, index, contours, page_bounds, false)?;
    // The strict read that proves the paths complete runs last, and only on a page whose filled paths
    // show rows of outlined text: such a page goes to OCR, which costs far more than this read. ~keep
    if rows >= MIN_PROSE_ROWS
        && !doc
            .bounded_page_local_read_passes(index, MAX_PAGE_BYTES, MAX_PAGE_OPERATORS, margin_only)
            .unwrap_or(false)
    {
        return None;
    }
    Some(rows)
}

/// Rows of at least `MIN_CONTOURS_PER_ROW` marks that no native character touches. `transpose` swaps the
/// axes of the native characters, as the marks of a page turned a quarter already are. ~keep
fn clear_rows(
    doc: &PdfDocument,
    index: usize,
    contours: Vec<Rect>,
    page_bounds: Rect,
    transpose: bool,
) -> Option<usize> {
    let native_boxes: Vec<_> = doc
        .extract_chars(index)
        .ok()?
        .into_iter()
        .filter(|glyph| !glyph.char.is_whitespace())
        .map(|glyph| if transpose { transposed(&glyph.bbox) } else { glyph.bbox })
        .take(MAX_NATIVE_NONSPACE + 1)
        .collect();
    if !(1..=MAX_NATIVE_NONSPACE).contains(&native_boxes.len()) {
        return None;
    }
    Some(
        aligned_rows(contours)
            .into_iter()
            .filter(|(row, count)| {
                *count >= MIN_CONTOURS_PER_ROW
                    && row.width >= MIN_ROW_WIDTH_IN_HEIGHTS * row.height
                    && page_bounds.contains_rect(row)
                    && native_boxes.iter().all(|bounds| !row.intersects(bounds))
            })
            .count(),
    )
}

/// The rows of lettering drawn as stroked lines. A mark is the rendered extent of an unfilled stroked path;
/// marks that touch join into one glyph, so a letter drawn as several strokes counts once and a dotted
/// leader or a hatch, whose marks do not join into glyph-sized shapes, counts for nothing. The same row
/// test as `outline_rows` then applies. A page turned a quarter reads its columns as rows. ~keep
fn stroke_rows(doc: &PdfDocument, index: usize, native_nonspace: usize) -> Option<usize> {
    let rotation = doc.get_page_rotation(index).ok()?;
    let transpose = matches!(rotation, 90 | 270);
    if doc.get_page_content_data(index).ok()?.len() > MAX_PAGE_BYTES {
        return None;
    }
    let (left, bottom, right, top) = doc.get_page_media_box(index).ok()?;
    let mut page_bounds = Rect::new(left, bottom, right - left, top - bottom);
    if transpose {
        page_bounds = transposed(&page_bounds);
    }
    let marks: Vec<Rect> = doc
        .extract_paths(index)
        .ok()?
        .iter()
        .filter(|path| path.layer.is_none() && path.has_stroke() && !path.has_fill())
        .map(PathContent::rendered_bbox)
        .map(|bounds| if transpose { transposed(&bounds) } else { bounds })
        .filter(|bounds| bounds.width.max(bounds.height) <= *BODY_CONTOUR_WIDTH_PT.end())
        .collect();
    let glyphs = stroke_glyphs(marks)?;
    let min_glyphs = (MIN_CONTOURS_PER_ROW * MIN_PROSE_ROWS).max(native_nonspace * MIN_CONTOURS_PER_NATIVE_CHARACTER);
    if glyphs.len() < min_glyphs {
        return None;
    }
    clear_rows(doc, index, glyphs, page_bounds, transpose)
}

/// The rectangle with its axes swapped: the columns of a page turned a quarter are rows here.
fn transposed(rect: &Rect) -> Rect {
    Rect::new(rect.y, rect.x, rect.height, rect.width)
}

/// Joins marks whose extents touch into one glyph each and keeps the glyphs of body size. `None` when the
/// pair checks pass `MAX_CLUSTER_PAIR_CHECKS`, which a page of dense hatching reaches.
fn stroke_glyphs(marks: Vec<Rect>) -> Option<Vec<Rect>> {
    fn root(parent: &mut [usize], mut node: usize) -> usize {
        while parent[node] != node {
            parent[node] = parent[parent[node]];
            node = parent[node];
        }
        node
    }
    let mut parent: Vec<usize> = (0..marks.len()).collect();
    let mut grid: std::collections::HashMap<(i32, i32), Vec<usize>> = std::collections::HashMap::new();
    let mut checks = 0usize;
    let cell = |value: f32| (value / CLUSTER_GRID_PT).floor() as i32;
    for (index, mark) in marks.iter().enumerate() {
        let touch = Rect::new(
            mark.x - TOUCH_SLACK_PT,
            mark.y - TOUCH_SLACK_PT,
            mark.width + 2.0 * TOUCH_SLACK_PT,
            mark.height + 2.0 * TOUCH_SLACK_PT,
        );
        for gx in cell(touch.x)..=cell(touch.x + touch.width) {
            for gy in cell(touch.y)..=cell(touch.y + touch.height) {
                let bucket = grid.entry((gx, gy)).or_default();
                for &other in bucket.iter() {
                    checks += 1;
                    if checks > MAX_CLUSTER_PAIR_CHECKS {
                        return None;
                    }
                    if touch.intersects(&marks[other]) {
                        let (a, b) = (root(&mut parent, index), root(&mut parent, other));
                        parent[a] = b;
                    }
                }
                bucket.push(index);
            }
        }
    }
    let mut glyphs: std::collections::HashMap<usize, Rect> = std::collections::HashMap::new();
    for (index, mark) in marks.iter().enumerate() {
        let joined = root(&mut parent, index);
        glyphs
            .entry(joined)
            .and_modify(|rect| *rect = rect.union(mark))
            .or_insert(*mark);
    }
    Some(
        glyphs
            .into_values()
            .filter(|rect| BODY_CONTOUR_WIDTH_PT.contains(&rect.width) && BODY_CONTOUR_HEIGHT_PT.contains(&rect.height))
            .collect(),
    )
}

fn filled_contours(paths: &[PathContent]) -> Vec<Rect> {
    let mut contours = Vec::new();
    for path in paths.iter().filter(|path| path.layer.is_none() && path.has_fill()) {
        let starts = path
            .operations
            .iter()
            .enumerate()
            .filter_map(|(index, op)| matches!(op, PathOperation::MoveTo(..)).then_some(index));
        for start in starts {
            let contour = &path.operations[start..];
            // `path.bbox` is the fill cut to the active clip, while the operations are the whole fill. ~keep
            if let Some(bounds) = contour_bounds(contour).filter(|bounds| bounds.intersects(&path.bbox)) {
                contours.push(bounds);
            }
        }
    }
    contours
}

fn contour_bounds(operations: &[PathOperation]) -> Option<Rect> {
    let mut points = Vec::new();
    let mut curved = false;
    for op in operations {
        match *op {
            PathOperation::MoveTo(x, y) if points.is_empty() => points.push((x, y)),
            PathOperation::LineTo(x, y) => points.push((x, y)),
            PathOperation::CurveTo(ax, ay, bx, by, x, y) => {
                curved = true;
                points.extend([(ax, ay), (bx, by), (x, y)]);
            }
            PathOperation::ClosePath if curved => return glyph_sized_bounds(&points),
            _ => return None,
        }
    }
    None
}

fn glyph_sized_bounds(points: &[(f32, f32)]) -> Option<Rect> {
    let (mut left, mut bottom, mut right, mut top) =
        (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    for &(x, y) in points {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        left = left.min(x);
        bottom = bottom.min(y);
        right = right.max(x);
        top = top.max(y);
    }
    let (width, height) = (right - left, top - bottom);
    // Body-sized contour evidence, excluding rules, accents and large outlined artwork. ~keep
    (BODY_CONTOUR_WIDTH_PT.contains(&width) && BODY_CONTOUR_HEIGHT_PT.contains(&height))
        .then(|| Rect::new(left, bottom, width, height))
}

fn aligned_rows(mut contours: Vec<Rect>) -> Vec<(Rect, usize)> {
    contours.sort_unstable_by(|left, right| left.y.total_cmp(&right.y));
    let mut rows: Vec<(Rect, usize)> = Vec::new();
    for contour in contours {
        if let Some((bounds, count)) = rows.last_mut()
            && contour.y < bounds.y + bounds.height
        {
            *bounds = bounds.union(&contour);
            *count += 1;
        } else {
            rows.push((contour, 1));
        }
    }
    rows
}

#[cfg(test)]
#[path = "outline_ocr/uncovered_tests.rs"]
mod uncovered_tests;

#[cfg(test)]
mod tests {
    use super::uncovered_tests::ocr_config;
    use super::*;

    fn page_with_content(content: &str) -> PdfDocument {
        page_with_media_box("0 0 612 792", content)
    }

    fn page_with_media_box(media_box: &str, content: &str) -> PdfDocument {
        page_with_xobjects(media_box, content, &[])
    }

    fn page_with_xobjects(media_box: &str, content: &str, xobjects: &[(&str, String)]) -> PdfDocument {
        page_with_rotation(media_box, content, xobjects, 0)
    }

    /// A page whose resources name each XObject of `xobjects`, as objects 6 and up, turned by `rotation`.
    fn page_with_rotation(media_box: &str, content: &str, xobjects: &[(&str, String)], rotation: i32) -> PdfDocument {
        let names: Vec<_> = xobjects
            .iter()
            .enumerate()
            .map(|(index, (name, _))| format!("/{name} {} 0 R", 6 + index))
            .collect();
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [{media_box}] /Rotate {rotation} /Contents 4 0 R \
                 /Resources << /Font << /F1 5 0 R >> /XObject << {} >> >> >>",
                names.join(" ")
            ),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        objects.extend(xobjects.iter().map(|(_, body)| body.clone()));
        pdf_of_objects(&objects)
    }

    /// The document whose objects are `objects`, numbered from 1 in order, with the first as the catalog.
    fn pdf_of_objects(objects: &[String]) -> PdfDocument {
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, body) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for offset in offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        PdfDocument::from_bytes(pdf).unwrap()
    }

    fn text_at(y: u32, text: &str) -> String {
        format!("BT /F1 10 Tf 72 {y} Td ({text}) Tj ET\n")
    }

    #[test]
    fn text_inside_the_top_and_bottom_bands_is_not_body_text() {
        let page = page_with_content(&(text_at(750, "Running header") + &text_at(40, "Page 7")));
        assert_eq!(body_nonspace(&page, 0), Some(0));
    }

    #[test]
    fn white_text_inside_a_band_is_body_text() {
        let page = page_with_content(&format!("1 g {}", text_at(760, "Whiteheading")));
        page.set_keep_white_text(true);
        assert_eq!(body_nonspace(&page, 0), Some("Whiteheading".len()));
    }

    #[test]
    fn text_in_render_mode_3_inside_a_band_is_body_text() {
        let page = page_with_content(&format!("3 Tr {}", text_at(760, "Hiddenheading")));
        assert_eq!(body_nonspace(&page, 0), Some("Hiddenheading".len()));
    }

    #[test]
    fn text_in_render_mode_7_inside_a_band_is_body_text() {
        let page = page_with_content(&format!("7 Tr {}", text_at(760, "Clippedheading")));
        assert_eq!(body_nonspace(&page, 0), Some("Clippedheading".len()));
    }

    #[test]
    fn hidden_text_counts_beside_visible_margin_text() {
        let content = format!("{}3 Tr {}", text_at(780, "Visible"), text_at(30, "Hiddenfooter"));
        assert_eq!(
            body_nonspace(&page_with_content(&content), 0),
            Some("VisibleHiddenfooter".len())
        );
    }

    #[test]
    fn hidden_margin_text_counts_beside_white_margin_text_the_read_drops() {
        // The read drops the white footer and keeps the render mode 3 one. Both hold 12 non-space
        // characters, so two reads under different white-text rules would count the same. ~keep
        let content = format!(
            "{}3 Tr {}0 Tr 1 g {}",
            text_at(780, "Visible"),
            text_at(30, "Hiddenfooter"),
            text_at(50, "Whitefooter1")
        );
        let page = page_with_content(&content);
        page.set_keep_white_text(false);
        let native = "VisibleHiddenfooter".len();

        let body = body_nonspace(&page, 0);

        assert_eq!(body, Some(native));
        assert_eq!(
            native_allowance(body, native),
            (native, false),
            "the page keeps the native-line check"
        );
    }

    #[test]
    fn white_margin_text_the_read_drops_leaves_a_margin_only_page() {
        let page = page_with_content(&format!(
            "{}1 g {}",
            text_at(780, "Visible"),
            text_at(30, "Whitefooter1")
        ));
        page.set_keep_white_text(false);
        let body = body_nonspace(&page, 0);
        assert_eq!(body, Some(0));
        assert_eq!(native_allowance(body, "Visible".len()), (0, true));
    }

    #[test]
    fn dark_text_inside_a_band_stays_margin_text() {
        let page = page_with_content(&format!("0.5 g {}", text_at(760, "Greyheading")));
        assert_eq!(body_nonspace(&page, 0), Some(0));
    }

    #[test]
    fn text_between_the_bands_is_body_text() {
        let page = page_with_content(&(text_at(750, "Running header") + &text_at(400, "Body line")));
        assert_eq!(body_nonspace(&page, 0), Some("Bodyline".len()));
    }

    #[test]
    fn text_just_inside_the_band_edge_is_body_text() {
        // The band starts at 712.8 pt on a 792 pt page; a line whose glyphs start below it is body text. ~keep
        let page = page_with_content(&text_at(700, "Almost header"));
        assert_eq!(body_nonspace(&page, 0), Some("Almostheader".len()));
        let page = page_with_content(&text_at(90, "Almost footer"));
        assert_eq!(body_nonspace(&page, 0), Some("Almostfooter".len()));
    }

    #[test]
    fn artifact_text_between_the_bands_is_not_body_text() {
        let marked = format!(
            "/Artifact << /Type /Pagination >> BDC\n{}EMC\n",
            text_at(400, "Folio 12")
        );
        let page = page_with_content(&(marked + &text_at(300, "Real text")));
        assert_eq!(body_nonspace(&page, 0), Some("Realtext".len()));
    }

    #[test]
    fn the_bands_follow_a_media_box_that_does_not_start_at_the_origin() {
        // The box spans y 200 to 992, so the bands are 200 to 279.2 and 912.8 to 992. ~keep
        let page = page_with_media_box(
            "0 200 612 992",
            &(text_at(960, "Running header") + &text_at(230, "Page 7")),
        );
        assert_eq!(body_nonspace(&page, 0), Some(0));
        let page = page_with_media_box(
            "0 200 612 992",
            &(text_at(960, "Running header") + &text_at(600, "Body line")),
        );
        assert_eq!(body_nonspace(&page, 0), Some("Bodyline".len()));
    }

    #[test]
    fn a_page_with_margin_text_only_claims_no_native_allowance() {
        assert_eq!(native_allowance(Some(0), 14), (0, true));
        assert_eq!(native_allowance(Some(8), 14), (14, false));
        assert_eq!(native_allowance(None, 14), (14, false));
    }

    /// Three rows of 16 curved, glyph-sized outlines under a margin header, then `filler`.
    fn outlined_rows_page(filler: &str) -> PdfDocument {
        outlined_rows_under("Running header", filler)
    }

    fn outlined_rows_under(header: &str, filler: &str) -> PdfDocument {
        page_with_content(&(text_at(750, header) + &outlined_rows_ops() + filler))
    }

    fn outlined_rows_ops() -> String {
        let mut content = String::new();
        for row in 0..3 {
            for column in 0..16 {
                let (x, y) = (72 + column * 30, 400 - row * 30);
                content += &format!(
                    "{x} {y} m {} {} {} {} {x} {} c h f\n",
                    x + 8,
                    y + 2,
                    x + 8,
                    y + 8,
                    y + 10
                );
            }
        }
        content
    }

    #[test]
    fn rows_of_glyph_outlines_are_read() {
        assert_eq!(outline_rows(&outlined_rows_page(""), 0, 0, false), Some(3));
    }

    #[test]
    fn a_margin_only_page_with_sparse_ink_is_still_detected() {
        // Three rows are 48 outlines, the least that counts as prose. The long header would need 2 outlines
        // per header character if the page kept its native allowance, so only the margin-only verdict
        // lets these three rows through. ~keep
        let header = "Annual Report of the Planning Committee, Summary Tables of the Quarter";
        let native = header.chars().filter(|c| !c.is_whitespace()).count();
        assert!(native * MIN_CONTOURS_PER_NATIVE_CHARACTER > MIN_CONTOURS_PER_ROW * MIN_PROSE_ROWS);
        let page = outlined_rows_under(header, "");

        let (allowance, margin_only) = native_allowance(body_nonspace(&page, 0), native);
        assert!(margin_only);
        assert_eq!(allowance, 0);
        assert_eq!(outline_rows(&page, 0, allowance, margin_only), Some(MIN_PROSE_ROWS));
        assert_eq!(outline_rows(&page, 0, native, false), None);
    }

    #[test]
    fn rows_are_read_in_a_stream_of_more_than_160000_operators() {
        let filler = "q Q ".repeat(100_000);
        assert_eq!(outline_rows(&outlined_rows_page(&filler), 0, 0, false), Some(3));
    }

    #[test]
    fn rows_in_a_stream_past_the_operator_limit_are_no_candidate() {
        // The path read stops at the parser's operator cap and keeps the rows drawn before it; the strict
        // read refuses the stream, so the page holds no proven rows. ~keep
        let filler = "q Q ".repeat(MAX_PAGE_OPERATORS / 2 + 1);
        assert_eq!(outline_rows(&outlined_rows_page(&filler), 0, 0, false), None);
    }

    #[test]
    fn rows_are_read_in_a_stream_of_more_than_6_mib() {
        let filler = " ".repeat(7 * 1024 * 1024);
        assert_eq!(outline_rows(&outlined_rows_page(&filler), 0, 0, false), Some(3));
    }

    #[test]
    fn a_page_without_text_has_no_body_count() {
        assert_eq!(body_nonspace(&page_with_content("0 0 m 10 10 l S"), 0), None);
    }

    fn form(content: &str) -> String {
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 612 792] /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        )
    }

    const LOGO: &str = "<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray \
                        /BitsPerComponent 8 /Length 4 >>\nstream\nabcd\nendstream";

    /// Outlined rows under a running header that a form paints: a rule, a fill or a logo behind its text.
    fn outlined_rows_under_header_form(header: &str) -> PdfDocument {
        outlined_rows_with_body_under_header_form(header, "")
    }

    fn outlined_rows_with_body_under_header_form(header: &str, body: &str) -> PdfDocument {
        let content = format!("q 1 0 0 1 72 786 cm /Fm0 Do Q\n{body}{}", outlined_rows_ops());
        page_with_xobjects(
            "0 0 612 792",
            &content,
            &[("Fm0", form(header)), ("Lg", LOGO.to_string())],
        )
    }

    const HEADER_FORMS: [(&str, &str); 4] = [
        ("text", "BT /F1 8 Tf 0 -6 Td (Running header) Tj ET"),
        (
            "rule",
            "0.5 w 0 -10 m 468 -10 l S BT /F1 8 Tf 0 -6 Td (Running header) Tj ET",
        ),
        (
            "fill",
            "0.88 g 0 -12 468 16 re f 0 g BT /F1 8 Tf 0 -6 Td (Running header) Tj ET",
        ),
        (
            "logo",
            "q 40 0 0 14 430 -12 cm /Lg Do Q BT /F1 8 Tf 0 -6 Td (Running header) Tj ET",
        ),
    ];

    #[test]
    fn a_margin_only_page_reads_its_rows_through_a_header_form_that_paints() {
        for (kind, header) in HEADER_FORMS {
            let page = outlined_rows_under_header_form(header);
            assert_eq!(outline_rows(&page, 0, 0, true), Some(3), "a {kind} header form");
        }
    }

    #[test]
    fn a_page_with_body_text_stops_its_path_read_at_a_header_form_that_paints() {
        for (kind, header) in HEADER_FORMS.iter().skip(1) {
            let page = outlined_rows_under_header_form(header);
            assert_eq!(outline_rows(&page, 0, 0, false), None, "a {kind} header form");
        }
        let text_form = outlined_rows_under_header_form(HEADER_FORMS[0].1);
        assert_eq!(outline_rows(&text_form, 0, 0, false), Some(3));
    }

    const SCAN: &[u8] = include_bytes!("../../../tests/fixtures/ocr/raster_prose_stubs_2313.pdf");
    const SCAN_TEXT: &str =
        "Minutes of the municipal library planning committee and public consultation working group Page 7";

    /// The one-picture page of prose, with its header and page number positioned by `Td`, which the stub audit
    /// of the raster proof refuses, and `extra` drawn after them.
    fn scanned_page(extra: &str) -> PdfDocument {
        scanned_page_edited(|content| content, extra)
    }

    /// The page of [`scanned_page`] with its content stream changed by `edit` before the header and page number
    /// are positioned.
    fn scanned_page_edited(edit: impl FnOnce(String) -> String, extra: &str) -> PdfDocument {
        let mut pdf = lopdf::Document::load_mem(SCAN).unwrap();
        let page = pdf.get_pages()[&1];
        let [stream] = <[_; 1]>::try_from(pdf.get_page_contents(page)).unwrap();
        let content = edit(String::from_utf8(pdf.get_page_content(page)).unwrap());
        let content = content
            .replace("1 0 0 1 72 740 Tm", "72 740 Td")
            .replace("1 0 0 1 280 40 Tm", "280 40 Td");
        pdf.get_object_mut(stream)
            .unwrap()
            .as_stream_mut()
            .unwrap()
            .set_plain_content(format!("{content}\n{extra}").into_bytes());
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        PdfDocument::from_bytes(bytes).unwrap()
    }

    /// The scan fixture with its picture moved after the text, the picture covering the painted or
    /// invisible text. ~keep
    fn picture_after_text(hidden: bool) -> PdfDocument {
        let mut pdf = lopdf::Document::load_mem(SCAN).unwrap();
        let page = pdf.get_pages()[&1];
        let [stream] = <[_; 1]>::try_from(pdf.get_page_contents(page)).unwrap();
        let content = String::from_utf8(pdf.get_page_content(page)).unwrap();
        let draw = "q 612 0 0 792 0 0 cm /Panel Do Q";
        let rest = content.replacen(draw, "", 1);
        assert_ne!(rest, content, "the fixture holds the picture draw");
        let text = if hidden {
            rest.replace("BT /F1 12 Tf", "BT /F1 12 Tf 3 Tr")
        } else {
            rest
        };
        let content = format!("{}\n{draw}", text.trim_end());
        pdf.get_object_mut(stream)
            .unwrap()
            .as_stream_mut()
            .unwrap()
            .set_plain_content(content.into_bytes());
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        PdfDocument::from_bytes(bytes).unwrap()
    }

    fn pages_of(doc: &PdfDocument, text: &str) -> OutlinedPages {
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            ..ocr_config()
        };
        let boundaries = [PageBoundary {
            byte_start: 0,
            byte_end: text.len(),
            page_number: 1,
        }];
        candidates(doc, &config, text, &boundaries, &[])
    }

    /// `outlined` copies of the picture page, each with the three outlined rows drawn after its margin
    /// text, then the plain picture page. Every picture holds 1,938,816 pixels, so the five pages need
    /// more than the 8 Mi pixels that the raster proof shares between the pages of a document.
    fn outlined_pages_then_a_scan(outlined: usize) -> PdfDocument {
        let mut pdf = lopdf::Document::load_mem(SCAN).unwrap();
        let scan = pdf.get_pages()[&1];
        let content = String::from_utf8(pdf.get_page_content(scan)).unwrap();
        let content = content
            .replace("1 0 0 1 72 740 Tm", "72 740 Td")
            .replace("1 0 0 1 280 40 Tm", "280 40 Td");
        let [stream] = <[_; 1]>::try_from(pdf.get_page_contents(scan)).unwrap();
        pdf.get_object_mut(stream)
            .unwrap()
            .as_stream_mut()
            .unwrap()
            .set_plain_content(content.clone().into_bytes());
        let page = pdf.get_object(scan).unwrap().as_dict().unwrap().clone();
        let parent = page.get(b"Parent").unwrap().as_reference().unwrap();
        let mut kids = Vec::new();
        for _ in 0..outlined {
            let drawn = format!("{content}\n{}", outlined_rows_ops());
            let contents = pdf.add_object(lopdf::Stream::new(lopdf::Dictionary::new(), drawn.into_bytes()));
            let mut copy = page.clone();
            copy.set("Contents", lopdf::Object::Reference(contents));
            kids.push(lopdf::Object::Reference(pdf.add_object(copy)));
        }
        kids.push(lopdf::Object::Reference(scan));
        let pages = pdf.get_object_mut(parent).unwrap().as_dict_mut().unwrap();
        pages.set("Count", i64::try_from(kids.len()).unwrap());
        pages.set("Kids", lopdf::Object::Array(kids));
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        PdfDocument::from_bytes(bytes).unwrap()
    }

    #[test]
    fn an_outlined_page_leaves_the_raster_budget_to_a_later_scan() {
        let doc = outlined_pages_then_a_scan(4);
        let text = [SCAN_TEXT; 5].join("\n");
        let boundaries: Vec<PageBoundary> = (0..5)
            .map(|page| PageBoundary {
                byte_start: page * (SCAN_TEXT.len() + 1),
                byte_end: page * (SCAN_TEXT.len() + 1) + SCAN_TEXT.len(),
                page_number: page as u32 + 1,
            })
            .collect();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            ..ocr_config()
        };
        let pages = candidates(&doc, &config, &text, &boundaries, &[]);
        assert_eq!(pages.margin_only, vec![1, 2, 3, 4, 5], "{:?}", pages.sparse_body);
        assert!(pages.sparse_body.is_empty());
    }

    #[test]
    fn a_picture_of_prose_with_margin_text_only_is_a_margin_only_candidate() {
        let pages = pages_of(&scanned_page(""), SCAN_TEXT);
        assert_eq!(pages.margin_only, vec![1]);
        assert!(pages.sparse_body.is_empty());
    }

    #[test]
    fn a_margin_only_page_with_a_painting_header_form_is_a_candidate_through_the_route() {
        for (kind, header) in HEADER_FORMS {
            let pages = pages_of(&outlined_rows_under_header_form(header), "Running header");
            assert_eq!(pages.margin_only, vec![1], "a {kind} header form");
            assert!(pages.sparse_body.is_empty(), "a {kind} header form");
        }
    }

    #[test]
    fn a_margin_only_page_with_a_clipped_header_form_is_a_candidate() {
        let header = "q 0 -12 468 16 re W n BT /F1 8 Tf 0 -6 Td (Running header) Tj ET Q";
        let pages = pages_of(&outlined_rows_under_header_form(header), "Running header");
        assert_eq!(pages.margin_only, vec![1]);
        assert!(pages.sparse_body.is_empty());
    }

    #[test]
    fn a_margin_only_page_with_66_header_forms_is_a_candidate() {
        let names: Vec<String> = (1..66).map(|index| format!("Fm{index}")).collect();
        let mut forms = vec![("Fm0", form(HEADER_FORMS[0].1))];
        forms.extend(names.iter().map(|name| (name.as_str(), form("q Q"))));
        let paint: String = names.iter().map(|name| format!("/{name} Do ")).collect();
        let content = format!("q 1 0 0 1 72 786 cm /Fm0 Do Q\n{paint}\n{}", outlined_rows_ops());
        let pages = pages_of(&page_with_xobjects("0 0 612 792", &content, &forms), "Running header");
        assert_eq!(pages.margin_only, vec![1]);
        assert!(pages.sparse_body.is_empty());
    }

    #[test]
    fn a_page_with_body_text_and_a_painting_header_form_is_no_candidate_through_the_route() {
        let body = "BT /F1 12 Tf 72 600 Td (Body line) Tj ET\n";
        for (kind, header) in HEADER_FORMS.iter().skip(1) {
            let page = outlined_rows_with_body_under_header_form(header, body);
            let pages = pages_of(&page, "Body line Running header");
            assert!(
                pages.margin_only.is_empty() && pages.sparse_body.is_empty(),
                "a {kind} header form"
            );
        }
    }

    #[test]
    fn a_chart_under_margin_text_is_not_a_candidate() {
        // Thin rules, wide bars and glyph-sized markers on a slope: vector ink that is not text. ~keep
        let mut chart = String::new();
        for rule in 0..20 {
            let y = 200 + rule * 20;
            chart += &format!("72 {y} m 540 {y} l S\n");
        }
        for bar in 0..12 {
            chart += &format!("{} 200 30 {} re f\n", 80 + bar * 38, 40 + bar * 15);
        }
        for marker in 0..20 {
            let (x, y) = (80 + marker * 22, 150 + marker * 25);
            chart += &format!(
                "{x} {y} m {} {} {} {} {x} {} c h f\n",
                x + 8,
                y + 2,
                x + 8,
                y + 8,
                y + 10
            );
        }
        let content = text_at(780, "Quarterly report") + &chart + &text_at(20, "Page 1");
        let pages = pages_of(&page_with_content(&content), "Quarterly report Page 1");
        assert!(pages.margin_only.is_empty() && pages.sparse_body.is_empty());
    }

    #[test]
    fn a_picture_after_the_text_makes_the_page_a_covered_candidate() {
        for hidden in [false, true] {
            let page = picture_after_text(hidden);
            let pages = pages_of(&page, SCAN_TEXT);
            assert_eq!(pages.covered_layer, vec![1], "hidden={hidden}");
            assert!(pages.margin_only.is_empty() && pages.sparse_body.is_empty());
        }
    }

    #[test]
    fn a_native_table_under_opaque_paint_becomes_a_covered_layer() {
        let hidden = "BT /F1 12 Tf 72 500 Td (alpha bravo charlie delta echo foxtrot golf hotel india juliet) Tj ET\n";
        let visible = "BT /F1 12 Tf 72 700 Td (Shown words here) Tj ET\n";
        let cover = "1 g 0 0 612 792 re f 0 g\n";
        let table = crate::types::Table {
            page_number: 1,
            bounding_box: Some(crate::types::BoundingBox {
                x0: 0.0,
                y0: 0.0,
                x1: 612.0,
                y1: 792.0,
            }),
            ..Default::default()
        };
        let mut covered = OutlinedPages::default();
        mark_covered_table_pages(
            &mut covered,
            &page_with_content(&format!("{hidden}{cover}{visible}")),
            &ocr_config(),
            std::slice::from_ref(&table),
        );
        assert_eq!(covered.covered_layer, vec![1]);
        let mut uncovered = OutlinedPages::default();
        mark_covered_table_pages(
            &mut uncovered,
            &page_with_content(&format!("{hidden}{visible}")),
            &ocr_config(),
            std::slice::from_ref(&table),
        );
        assert!(uncovered.covered_layer.is_empty());
    }

    #[test]
    fn covered_table_proof_respects_ocr_page_selection() {
        use crate::core::config::OcrMode;

        let content = concat!(
            "BT /F1 12 Tf 72 500 Td (alpha bravo charlie delta echo foxtrot) Tj ET\n",
            "1 g 0 0 612 792 re f 0 g\n",
        )
        .to_string();
        let doc = document_of_pages(&[content.clone(), content]);
        let tables = [1, 2].map(|page_number| crate::types::Table {
            page_number,
            ..Default::default()
        });

        for (ocr_mode, expected) in [
            (OcrMode::Disabled, vec![]),
            (OcrMode::Auto, vec![]),
            (OcrMode::ForcePages { pages: vec![2] }, vec![2]),
            (OcrMode::Force, vec![1, 2]),
        ] {
            let config = ExtractionConfig {
                ocr_mode,
                ocr_near_empty_fallback: Some(false),
                ..ocr_config()
            };
            let mut pages = OutlinedPages::default();
            mark_covered_table_pages(&mut pages, &doc, &config, &tables);
            assert_eq!(pages.covered_layer, expected, "{:?}", config.ocr_mode);
        }
    }

    #[test]
    fn covered_table_proof_runs_for_scanned_pages_strategy() {
        let content = concat!(
            "BT /F1 12 Tf 72 500 Td (alpha bravo charlie delta echo foxtrot) Tj ET\n",
            "1 g 0 0 612 792 re f 0 g\n",
        )
        .to_string();
        let doc = page_with_content(&content);
        let tables = [crate::types::Table {
            page_number: 1,
            ..Default::default()
        }];
        let config = ExtractionConfig {
            ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.5 },
            ..ocr_config()
        };
        let mut pages = OutlinedPages::default();
        mark_covered_table_pages(&mut pages, &doc, &config, &tables);
        assert_eq!(pages.covered_layer, vec![1]);
    }

    #[test]
    fn a_picture_of_prose_with_painted_body_text_is_a_sparse_body_candidate() {
        let body = "BT /F1 12 Tf 72 400 Td (Body line of the page) Tj ET\n";
        let pages = pages_of(&scanned_page(body), "Body line of the page");
        assert!(pages.margin_only.is_empty());
        assert_eq!(pages.sparse_body, vec![1]);
    }

    #[test]
    fn a_picture_of_prose_with_hidden_margin_text_is_a_candidate() {
        for hide in ["1 g ", "3 Tr "] {
            let hidden = format!("BT /F1 12 Tf {hide}72 780 Td (Hidden heading) Tj ET\n");
            let pages = pages_of(&scanned_page(&hidden), "Hidden heading");
            let mut listed = pages.margin_only.clone();
            listed.extend(&pages.sparse_body);
            assert_eq!(listed, vec![1], "text drawn with `{hide}`");
        }
    }

    /// `rows` rows of 16 letters, each two crossing strokes; `columns` draws the rows as columns of a turned page.
    fn stroked_letters(rows: i32, columns: bool) -> String {
        let mut content = String::new();
        for row in 0..rows {
            for letter in 0..16 {
                let (x, y) = (72 + letter * 30, 400 - row * 30);
                let (x, y) = if columns { (y, x) } else { (x, y) };
                let (dx, dy) = if columns { (10, 8) } else { (8, 10) };
                content += &format!(
                    "{x} {y} m {} {} l S {x} {} m {} {y} l S\n",
                    x + dx,
                    y + dy,
                    y + dy,
                    x + dx
                );
            }
        }
        content
    }

    fn header(content: &str) -> String {
        text_at(750, "Running header") + content
    }

    #[test]
    fn rows_of_stroked_letters_are_read() {
        let page = page_with_content(&header(&stroked_letters(3, false)));
        assert_eq!(stroke_rows(&page, 0, 0), Some(3));
    }

    #[test]
    fn rows_of_stroked_letters_are_read_on_a_page_turned_180_degrees() {
        let page = page_with_rotation("0 0 612 792", &header(&stroked_letters(3, false)), &[], 180);
        assert_eq!(stroke_rows(&page, 0, 0), Some(3));
    }

    #[test]
    fn columns_of_stroked_letters_are_the_rows_of_a_page_turned_a_quarter() {
        for rotation in [90, 270] {
            let page = page_with_rotation("0 0 612 792", &header(&stroked_letters(3, true)), &[], rotation);
            assert_eq!(stroke_rows(&page, 0, 0), Some(3), "turned {rotation}");
        }
        let upright = page_with_content(&header(&stroked_letters(3, true)));
        assert_eq!(
            stroke_rows(&upright, 0, 0),
            Some(0),
            "the same columns on an upright page"
        );
    }

    #[test]
    fn rows_of_stroked_letters_are_no_rows_on_a_page_turned_a_quarter_when_drawn_as_rows() {
        let page = page_with_rotation("0 0 612 792", &header(&stroked_letters(3, false)), &[], 90);
        assert_eq!(stroke_rows(&page, 0, 0), Some(0));
    }

    #[test]
    fn two_rows_of_stroked_letters_are_not_prose() {
        let page = page_with_content(&header(&stroked_letters(2, false)));
        assert_eq!(stroke_rows(&page, 0, 0), None);
    }

    #[test]
    fn stroked_letters_fewer_than_twice_the_native_characters_are_no_rows() {
        let page = page_with_content(&header(&stroked_letters(3, false)));
        let native = "Runningheader".len();
        assert_eq!(stroke_rows(&page, 0, native), Some(3));
        assert_eq!(
            stroke_rows(&page, 0, 25),
            None,
            "25 characters need 50 letters, the page holds 48"
        );
    }

    #[test]
    fn a_native_character_inside_a_row_of_stroked_letters_drops_that_row() {
        let page = page_with_content(&header(&(stroked_letters(3, false) + &text_at(405, "Label"))));
        assert_eq!(
            stroke_rows(&page, 0, 0),
            Some(2),
            "two rows remain, one fewer than a page needs"
        );
    }

    #[test]
    fn filled_marks_are_not_stroked_letters() {
        let mut content = String::new();
        for row in 0..3 {
            for letter in 0..16 {
                content += &format!("{} {} 8 10 re B\n", 72 + letter * 30, 400 - row * 30);
            }
        }
        assert_eq!(stroke_rows(&page_with_content(&header(&content)), 0, 0), None);
    }

    #[test]
    fn stroked_letters_in_an_optional_content_layer_are_not_read() {
        let layered = format!(
            "/OC << /Type /OCG /Name (Notes) >> BDC\n{}EMC\n",
            stroked_letters(3, false)
        );
        assert_eq!(stroke_rows(&page_with_content(&header(&layered)), 0, 0), None);
    }

    #[test]
    fn stroked_letters_of_zero_line_width_are_not_stroked_letters() {
        let page = page_with_content(&header(&format!("0 w\n{}", stroked_letters(3, false))));
        assert_eq!(stroke_rows(&page, 0, 0), None);
    }

    #[test]
    fn a_ruled_line_under_each_row_of_stroked_letters_does_not_hide_the_letters() {
        let mut content = stroked_letters(3, false);
        for row in 0..3 {
            let y = 400 - row * 30;
            content += &format!("60 {y} m 560 {y} l S\n");
        }
        assert_eq!(stroke_rows(&page_with_content(&header(&content)), 0, 0), Some(3));
    }

    #[test]
    fn a_native_character_inside_a_column_of_a_page_turned_a_quarter_drops_that_row() {
        let label = "BT /F1 10 Tf 401 300 Td (L) Tj ET\n";
        let content = header(&(stroked_letters(3, true) + label));
        let page = page_with_rotation("0 0 612 792", &content, &[], 90);
        assert_eq!(stroke_rows(&page, 0, 0), Some(2));
    }

    #[test]
    fn dotted_leaders_are_not_stroked_letters() {
        let mut content = String::from("[1 3] 0 d\n");
        for row in 0..6 {
            content += &format!("72 {} m 540 {} l S\n", 400 - row * 20, 400 - row * 20);
        }
        for dot in 0..200 {
            content += &format!("{} 300 m {} 300 l S\n", 72 + dot * 2, 73 + dot * 2);
        }
        assert_eq!(stroke_rows(&page_with_content(&header(&content)), 0, 0), None);
    }

    #[test]
    fn hatching_is_not_stroked_letters() {
        let mut content = String::new();
        for row in 0..3 {
            for line in 0..120 {
                let x = 72 + line * 4;
                content += &format!("{x} {} m {} {} l S\n", 400 - row * 30, x + 10, 410 - row * 30);
            }
        }
        assert_eq!(stroke_rows(&page_with_content(&header(&content)), 0, 0), None);
    }

    #[test]
    fn strokes_wider_than_a_letter_are_not_letters() {
        let mut content = String::new();
        for row in 0..3 {
            for letter in 0..16 {
                content += &format!(
                    "{} {} m {} {} l S\n",
                    72 + letter * 30,
                    400 - row * 30,
                    100 + letter * 30,
                    410 - row * 30
                );
            }
        }
        assert_eq!(stroke_rows(&page_with_content(&header(&content)), 0, 0), None);
    }

    #[test]
    fn touching_marks_join_into_one_glyph_and_distant_marks_stay_apart() {
        let touching = vec![Rect::new(0.0, 0.0, 8.0, 10.0), Rect::new(8.0, 0.0, 8.0, 10.0)];
        let joined = stroke_glyphs(touching).unwrap();
        assert_eq!(joined.len(), 1);
        assert_eq!((joined[0].width, joined[0].height), (16.0, 10.0));
        let apart = vec![Rect::new(0.0, 0.0, 8.0, 10.0), Rect::new(30.0, 0.0, 8.0, 10.0)];
        assert_eq!(stroke_glyphs(apart).unwrap().len(), 2);
    }

    #[test]
    fn a_cluster_larger_than_a_letter_is_no_glyph() {
        let chain: Vec<Rect> = (0..10)
            .map(|index| Rect::new(index as f32 * 8.0, 0.0, 9.0, 10.0))
            .collect();
        assert!(stroke_glyphs(chain).unwrap().is_empty());
    }

    #[test]
    fn marks_past_the_pair_check_budget_give_no_glyphs() {
        let pile: Vec<Rect> = (0..3000).map(|_| Rect::new(0.0, 0.0, 5.0, 5.0)).collect();
        assert!(stroke_glyphs(pile).is_none());
    }

    #[test]
    fn a_page_of_stroked_letters_under_a_margin_header_is_a_margin_only_candidate() {
        let pages = pages_of(
            &page_with_content(&header(&stroked_letters(3, false))),
            "Running header",
        );
        assert_eq!(pages.margin_only, vec![1]);
    }

    #[test]
    fn a_covered_margin_header_is_rejected_but_a_visible_footer_preserves_the_band() {
        let cover = "1 g 0 730 612 62 re f 0 g\n";
        let content = header(&(cover.to_string() + &stroked_letters(3, false)));
        let covered = pages_of(&page_with_content(&content), "Running header");
        assert_eq!(covered.covered_layer, vec![1]);
        assert!(covered.margin_only.is_empty());

        let dark_footer = text_at(40, "Page number");
        let light_footer = format!("0 g 0 0 612 64 re f 1 g\n{dark_footer}0 g\n");
        let dark = pages_of(
            &page_with_content(&(content.clone() + &dark_footer)),
            "Running header\nPage number",
        );
        assert!(dark.covered_layer.is_empty());
        assert_eq!(dark.margin_only, vec![1]);

        let light = pages_of(
            &page_with_content(&(content + &light_footer)),
            "Running header\nPage number",
        );
        assert!(light.covered_layer.is_empty(), "visible white text keeps the layer");
    }

    #[test]
    fn a_visible_punctuation_footer_keeps_the_margin_layer() {
        let cover = "1 g 0 730 612 62 re f 0 g\n";
        let content = header(&(cover.to_string() + &stroked_letters(3, false))) + &text_at(40, "***");
        let page = page_with_content(&content);
        let cancelled = || false;
        assert!(
            !super::super::ocr::native_margin_layer_covered(&page, 0, 1 << 26, false, &cancelled),
            "visible punctuation is part of the margin layer",
        );
    }

    #[test]
    fn a_visible_type3_footer_keeps_the_margin_layer() {
        let content = header("1 g 0 730 612 62 re f 0 g\n") + "BT /F3 12 Tf 72 40 Td (a) Tj ET\n";
        let glyph = "1000 0 0 0 800 800 d1 0 0 800 800 re f";
        let page = pdf_of_objects(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R /F3 6 0 R >> >> >>"
                .to_string(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
             /CharProcs << /a 7 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> \
             /FirstChar 97 /LastChar 97 /Widths [1000] >>"
                .to_string(),
            format!("<< /Length {} >>\nstream\n{glyph}\nendstream", glyph.len()),
        ]);
        let lines = page.extract_text_lines(0).expect("native text");
        assert!(
            lines.iter().flat_map(|line| &line.words).any(|word| word.text == "a"),
            "the Type 3 footer must be present in the native layer",
        );
        assert!(
            !super::super::ocr::native_margin_layer_covered(&page, 0, 1 << 26, false, &|| false),
            "visible Type 3 paint remains in the glyph-free raster",
        );
    }

    #[test]
    fn a_covered_long_margin_header_does_not_block_outlined_rows() {
        let header_lines = [
            "The municipal library planning committee convened on Monday morning",
            "The advisory group considered improvements to the reading spaces",
            "A public consultation will follow the review of the proposed plans",
            "The project schedule includes another meeting before the end of May",
        ];
        let native_text = header_lines.join("\n");
        assert!(nonspace_count(&native_text) > MAX_NATIVE_NONSPACE);
        let mut content = String::new();
        for (y, line) in [776, 761, 746, 731].into_iter().zip(header_lines) {
            content.push_str(&text_at(y, line));
        }
        content.push_str("1 g 0 720 612 72 re f 0 g\n");
        content.push_str(&outlined_rows_ops());
        let doc = page_with_content(&content);

        assert_eq!(
            body_nonspace(&doc, 0),
            Some(0),
            "the header lies entirely in the margin"
        );
        let pages = pages_of(&doc, &native_text);
        assert_eq!(pages.covered_layer, vec![1]);
        assert!(pages.margin_only.is_empty() && pages.sparse_body.is_empty());

        let footer = "Visible footer";
        content.push_str("0 g 0 0 612 64 re f 1 g\n");
        content.push_str(&text_at(40, footer));
        let page = page_with_content(&content);
        let mixed = pages_of(&page, &format!("{native_text}\n{footer}"));
        assert!(mixed.covered_layer.is_empty());
        assert_eq!(mixed.margin_only, vec![1]);
        assert_eq!(mixed.visible_margin_layers.get(&1).map(String::as_str), Some(footer));
    }

    #[test]
    fn mixed_margin_visibility_is_preserved_at_the_thin_layer_boundary() {
        for total in [199, 200, 201] {
            let footer = "Visible footer";
            let mut remaining = total - nonspace_count(footer);
            let mut content = String::new();
            let mut rows = Vec::new();
            for y in [780, 765, 750, 735] {
                let count = remaining.min(50);
                if count == 0 {
                    break;
                }
                let row = "x".repeat(count);
                content.push_str(&text_at(y, &row));
                rows.push(row);
                remaining -= count;
            }
            assert_eq!(remaining, 0);
            content.push_str("1 g 0 720 612 72 re f 0 g\n");
            content.push_str(&stroked_letters(3, false));
            content.push_str(&text_at(40, footer));
            rows.push(footer.to_string());
            let text = rows.join("\n");
            assert_eq!(nonspace_count(&text), total);
            let pages = pages_of(&page_with_content(&content), &text);
            assert!(pages.covered_layer.is_empty(), "a visible footer remains at {total}");
            assert_eq!(pages.margin_only, vec![1], "mixed layer at {total}");
            assert_eq!(pages.visible_margin_layers.get(&1).map(String::as_str), Some(footer));
        }
    }

    #[test]
    fn opted_in_white_body_heading_survives_ocr_of_drawn_rows() {
        let heading = "A short heading below the band";
        let footer = "Page 7";
        let content = format!(
            "1 g {}0 g {}{}",
            text_at(690, heading),
            outlined_rows_ops(),
            text_at(40, footer)
        );
        let doc = page_with_content(&content);
        doc.set_keep_white_text(true);
        let source = format!("{heading}\n{footer}");
        let config = ExtractionConfig {
            pdf_options: Some(crate::core::config::PdfConfig {
                keep_white_text: true,
                ..Default::default()
            }),
            ..ocr_config()
        };
        let boundaries = [PageBoundary {
            byte_start: 0,
            byte_end: source.len(),
            page_number: 1,
        }];
        let pages = candidates(&doc, &config, &source, &boundaries, &[]);
        assert_eq!(pages.margin_only, vec![1]);
        assert_eq!(
            pages.visible_margin_layers.get(&1).map(String::as_str),
            Some(source.as_str())
        );

        let default = candidates(&doc, &ocr_config(), &source, &boundaries, &[]);
        assert!(default.visible_margin_layers.is_empty(), "the opt-in must be respected");

        let dark = page_with_content(&(text_at(690, heading) + &outlined_rows_ops() + &text_at(40, footer)));
        let pages = candidates(&dark, &config, &source, &boundaries, &[]);
        assert!(
            pages.visible_margin_layers.is_empty(),
            "ordinary native body text keeps its existing route"
        );
        let dark_default = candidates(&dark, &ocr_config(), &source, &boundaries, &[]);
        assert_eq!(pages.margin_only, dark_default.margin_only);
        assert_eq!(pages.sparse_body, dark_default.sparse_body);
    }

    #[test]
    fn keeping_white_margin_text_does_not_restore_white_text_under_later_paint() {
        let header = "White heading";
        let covered = "Covered white heading";
        let footer = "Visible footer";
        let content = "1 g ".to_owned()
            + &text_at(778, header)
            + &text_at(746, covered)
            + "1 g 0 730 612 34 re f 0 g\n"
            + &stroked_letters(3, false)
            + &text_at(40, footer);
        let doc = page_with_content(&content);
        doc.set_keep_white_text(true);
        let source = format!("{header}\n{covered}\n{footer}");
        let mut config = ocr_config();
        assert_eq!(visible_margin_lines(&doc, 0, &config, &source).as_deref(), Some(footer));
        config.pdf_options = Some(crate::core::config::PdfConfig {
            keep_white_text: true,
            ..Default::default()
        });
        let expected = format!("{header}\n{footer}");
        assert_eq!(
            visible_margin_lines(&doc, 0, &config, &source).as_deref(),
            Some(expected.as_str())
        );
    }

    #[test]
    fn repeated_margin_rows_keep_their_own_visibility_in_source_order() {
        let repeated = "Repeated label";
        let content = text_at(780, repeated)
            + "1 g 0 720 612 72 re f 0 g\n"
            + &stroked_letters(3, false)
            + &text_at(40, repeated);
        let text = format!("{repeated}\n{repeated}");
        let doc = page_with_content(&content);
        assert_eq!(
            visible_margin_lines(&doc, 0, &ocr_config(), &text).as_deref(),
            Some(repeated)
        );
        let pages = pages_of(&doc, &text);
        assert_eq!(pages.margin_only, vec![1]);
        assert_eq!(pages.visible_margin_layers.get(&1).map(String::as_str), Some(repeated));

        let rows = vec![("First".to_string(), false), ("Second".to_string(), true)];
        assert_eq!(visible_rows_in_source_order(&rows, "Second\nFirst", false), None);
        assert_eq!(visible_rows_in_source_order(&rows, "First\nSecond\nExtra", false), None);
    }

    #[test]
    fn a_page_of_stroked_letters_beside_a_short_body_is_a_sparse_body_candidate() {
        let body = "Sheet title of the drawing set number twelve";
        let content = format!("{}{}", text_at(600, body), stroked_letters(5, false));
        let pages = pages_of(&page_with_content(&content), body);
        assert_eq!(pages.sparse_body, vec![1]);
        assert!(pages.margin_only.is_empty());
    }

    #[test]
    fn a_page_of_body_text_without_stroked_letters_is_no_candidate() {
        let body = "Sheet title of the drawing set number twelve";
        let pages = pages_of(&page_with_content(&text_at(600, body)), body);
        assert!(pages.sparse_body.is_empty() && pages.margin_only.is_empty());
    }

    /// A document with one page for each of `contents`, all sharing one Helvetica font.
    fn document_of_pages(contents: &[String]) -> PdfDocument {
        let kids: Vec<_> = (0..contents.len())
            .map(|page| format!("{} 0 R", 4 + 2 * page))
            .collect();
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!(
                "<< /Type /Pages /Kids [{}] /Count {} >>",
                kids.join(" "),
                contents.len()
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        for (page, content) in contents.iter().enumerate() {
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
                 /Resources << /Font << /F1 3 0 R >> >> >>",
                5 + 2 * page
            ));
            objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
        }
        pdf_of_objects(&objects)
    }

    const BODY_LINE: &str = "Body line";

    /// The candidates of a document whose pages each hold the native text `BODY_LINE`.
    fn candidates_of_pages(contents: &[String], config: &ExtractionConfig) -> OutlinedPages {
        let text = vec![BODY_LINE; contents.len()].join("\n");
        let boundaries: Vec<PageBoundary> = (0..contents.len())
            .map(|page| PageBoundary {
                byte_start: page * (BODY_LINE.len() + 1),
                byte_end: page * (BODY_LINE.len() + 1) + BODY_LINE.len(),
                page_number: page as u32 + 1,
            })
            .collect();
        candidates(&document_of_pages(contents), config, &text, &boundaries, &[])
    }

    /// Body text above three outlined rows: the page of outlined prose that the check finds.
    fn outlined_page() -> String {
        text_at(600, BODY_LINE) + &outlined_rows_ops()
    }

    #[test]
    fn every_outlined_page_of_a_long_document_is_a_candidate() {
        let pages = candidates_of_pages(&vec![outlined_page(); 40], &ocr_config());
        assert_eq!(pages.sparse_body, (1..=40).collect::<Vec<u32>>());
    }

    #[test]
    fn a_page_that_does_not_qualify_takes_no_rank() {
        let plain = text_at(600, BODY_LINE);
        let mut contents = vec![plain; 40];
        contents.extend(vec![outlined_page(); 3]);
        let pages = candidates_of_pages(&contents, &ocr_config());
        assert_eq!(pages.sparse_body, vec![41, 42, 43]);
    }

    #[test]
    fn a_cancelled_run_reads_no_page() {
        let token = crate::cancellation::CancellationToken::new();
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(token.clone()),
            ..ocr_config()
        };
        let contents = vec![outlined_page(); 3];
        assert_eq!(candidates_of_pages(&contents, &config).sparse_body, vec![1, 2, 3]);
        token.cancel();
        let pages = candidates_of_pages(&contents, &config);
        assert!(pages.sparse_body.is_empty() && pages.margin_only.is_empty());
    }

    /// The page of `outlined_rows_page` with its rows drawn after `clips`. The three rows span 340 to 410 pt:
    /// the lowest holds 340 to 350, the highest 400 to 410.
    fn outlined_rows_after(clips: &str) -> PdfDocument {
        page_with_content(&(text_at(750, "Running header") + clips + "\n" + &outlined_rows_ops()))
    }

    fn rows_after(clips: &str) -> Option<usize> {
        outline_rows(&outlined_rows_after(clips), 0, 0, false)
    }

    #[test]
    fn rows_that_a_page_clip_holds_or_meets_are_read() {
        for clip in [
            "0 0 612 792 re W",
            "50 300 500 200 re W*",
            "0 330 612 100 re W",
            "0 345 612 100 re W",
        ] {
            assert_eq!(rows_after(&format!("q {clip} n")), Some(3), "clip `{clip}`");
        }
    }

    #[test]
    fn rows_that_a_page_clip_hides_are_not_read() {
        for clip in [
            "0 0 50 50 re W",
            "0 420 612 100 re W",
            "0 0 612 200 re W*",
            "0 360 612 100 re W",
        ] {
            assert_eq!(rows_after(&format!("q {clip} n")), None, "clip `{clip}`");
        }
    }

    #[test]
    fn rows_in_one_fill_that_a_clip_hides_are_not_counted() {
        let mut fill = String::from("10 10 5 5 re\n");
        for row in 0..3 {
            for column in 0..16 {
                let (x, y) = (72 + column * 30, 400 - row * 30);
                fill += &format!("{x} {y} m {} {} {} {} {x} {} c h\n", x + 8, y + 2, x + 8, y + 8, y + 10);
            }
        }
        let hidden = page_with_content(&(text_at(750, "Running header") + "q 0 0 50 50 re W n\n" + &fill + "f\n"));
        assert_eq!(outline_rows(&hidden, 0, 0, false), None);
        let visible = page_with_content(&(text_at(750, "Running header") + "q 0 0 612 792 re W n\n" + &fill + "f\n"));
        assert_eq!(outline_rows(&visible, 0, 0, false), Some(3));
    }

    #[test]
    fn a_clip_rectangle_with_missing_operands_hides_none_of_the_rows() {
        for clip in ["0 0 50 re W n", "0 0 50 re W* n"] {
            assert_eq!(rows_after(clip), Some(3), "clip `{clip}`");
        }
    }

    #[test]
    fn a_clip_ends_with_the_save_that_holds_it() {
        assert_eq!(rows_after("q 0 0 50 50 re W n Q"), Some(3));
        assert_eq!(rows_after("q 0 0 612 792 re W n q 0 0 50 50 re W n Q"), Some(3));
    }

    #[test]
    fn a_clip_inside_a_clip_keeps_only_their_overlap() {
        assert_eq!(rows_after("q 0 360 612 100 re W n q 0 0 612 792 re W n"), None);
        assert_eq!(rows_after("q 0 0 612 792 re W n q 0 360 612 100 re W n"), None);
        assert_eq!(rows_after("q 0 0 50 50 re W n q 0 0 612 792 re W n"), None);
        assert_eq!(rows_after("q 0 0 612 792 re W n q 40 300 540 150 re W n"), Some(3));
    }

    #[test]
    fn a_clipped_outlined_page_is_a_candidate() {
        let page = outlined_rows_after("q 0 0 612 792 re W n");
        let pages = pages_of(&page, "Running header");
        assert_eq!(pages.margin_only, vec![1]);
        assert!(pages.sparse_body.is_empty());
    }

    #[test]
    fn a_page_with_painted_text_is_not_a_page_that_paints_nothing() {
        let doc = scanned_page("");
        assert!(!crate::extractors::pdf::ocr::VisibleRasterProof::paints_no_text(
            &doc, 0
        ));
    }

    fn with_block(edit: impl FnOnce(&mut ExtractionConfig)) -> bool {
        let mut config = ExtractionConfig {
            ocr: Some(Default::default()),
            ..Default::default()
        };
        edit(&mut config);
        requested(&config)
    }

    #[test]
    fn the_search_stops_at_each_refusal_of_the_automatic_route() {
        assert!(with_block(|_| {}));
        assert!(!with_block(|config| config.ocr_near_empty_fallback = Some(false)));
        assert!(!with_block(|config| config.ocr_mode = crate::OcrMode::Force));
        assert!(!with_block(
            |config| config.ocr_mode = crate::OcrMode::ForcePages { pages: vec![1] }
        ));
        assert!(!with_block(|config| config.ocr_mode = crate::OcrMode::Disabled));
        assert!(!with_block(
            |config| config.ocr_mode = crate::OcrMode::ScannedPages { min_confidence: 0.5 }
        ));
    }

    #[test]
    fn hidden_text_on_a_page_with_painted_text_keeps_the_native_line_check() {
        let hidden = "BT /F1 12 Tf 3 Tr 72 400 Td (Hidden body line of the page) Tj ET\n";
        let pages = pages_of(&scanned_page(hidden), "Hidden body line of the page");
        assert!(pages.margin_only.is_empty());
        assert_eq!(pages.sparse_body, vec![1]);
    }

    #[test]
    fn a_config_without_an_ocr_block_needs_an_automatic_backend_for_the_search() {
        crate::plugins::ensure_ocr_backends_initialized(crate::plugins::set::default_plugin_set());
        let without_block = ExtractionConfig::default();
        let with_block = ExtractionConfig {
            ocr: Some(Default::default()),
            ..Default::default()
        };
        assert!(crate::plugins::registry::automatic_ocr_backend_is_registered(
            crate::plugins::set::default_plugin_set()
        ));
        assert!(requested(&without_block), "an automatic backend is registered");

        let empty = crate::plugins::set::PluginSet::without_ocr_backends();
        assert!(!crate::plugins::registry::automatic_ocr_backend_is_registered(&empty));
        assert!(
            !requested(&without_block.with_plugin_set(empty.clone())),
            "no OCR block and no automatic backend"
        );
        assert!(
            requested(&with_block.with_plugin_set(empty)),
            "an OCR block names its own backend"
        );
    }

    #[test]
    fn a_page_that_paints_no_text_is_found_whatever_text_it_holds_that_does_not_paint() {
        use crate::extractors::pdf::ocr::VisibleRasterProof;
        let paints_no_text = |content: &str| VisibleRasterProof::paints_no_text(&page_with_content(content), 0);
        assert!(paints_no_text("q Q"), "no text at all");
        assert!(paints_no_text("BT /F1 12 Tf 72 400 Td (   ) Tj ET\n"), "blank text");
        assert!(
            paints_no_text("BT /F1 12 Tf 3 Tr 72 400 Td (Hidden) Tj ET\n"),
            "render mode 3"
        );
        assert!(!paints_no_text("BT /F1 12 Tf 72 400 Td (Shown) Tj ET\n"));
        let unreadable = VisibleRasterProof::paints_no_text(&page_with_content("q Q"), 5);
        assert!(!unreadable, "a page that cannot be read counts as painting");
    }

    #[test]
    fn a_picture_of_prose_whose_text_layer_paints_nothing_goes_to_the_probe_then_the_band_rule() {
        let hidden = |content: String| content.replace("BT /F1 12 Tf", "BT /F1 12 Tf 3 Tr");
        let pages = pages_of(&scanned_page_edited(hidden, ""), SCAN_TEXT);
        assert_eq!(pages.margin_only, vec![1], "{:?}", pages.sparse_body);
        assert_eq!(
            pages.hidden_layer,
            vec![1],
            "the hidden-layer probe judges the page first"
        );
        assert!(pages.sparse_body.is_empty());
    }

    fn nonspace_count(text: &str) -> usize {
        text.chars().filter(|c| !c.is_whitespace()).count()
    }

    /// The scan page whose text layer holds `total` non-space characters, and that layer. The layer is the
    /// header and page number of the scan, then margin lines of 8 pt text that lie over blank paper.
    fn scan_with_layer_of(total: usize) -> (PdfDocument, String) {
        let mut pad = total - nonspace_count(SCAN_TEXT);
        let (mut ops, mut text) = (String::new(), SCAN_TEXT.to_owned());
        for y in [780, 770, 760, 750] {
            let part = pad.min(60);
            if part == 0 {
                break;
            }
            let word = "x".repeat(part);
            ops += &format!("BT /F1 8 Tf 72 {y} Td ({word}) Tj ET\n");
            text += &format!("\n{word}");
            pad -= part;
        }
        assert_eq!(pad, 0, "the layer fits the margin lines");
        assert_eq!(nonspace_count(&text), total);
        (scanned_page(&ops), text)
    }

    #[test]
    fn a_layer_of_200_characters_is_a_candidate_and_one_of_201_is_not() {
        for (total, listed) in [(200, vec![1]), (201, vec![])] {
            let (page, text) = scan_with_layer_of(total);
            let pages = pages_of(&page, &text);
            assert_eq!(pages.margin_only, listed, "a layer of {total} characters");
            assert!(
                pages.hidden_layer.is_empty() && pages.long_hidden_layer.is_empty(),
                "a painted layer is not a hidden one"
            );
            assert!(pages.sparse_body.is_empty());
        }
    }

    /// A scanned page of prose whose whole text layer paints nothing and holds more than the thin-layer
    /// limit of non-space characters.
    fn long_hidden_layer_page() -> (PdfDocument, String) {
        let hidden = |content: String| content.replace("BT /F1 12 Tf", "BT /F1 12 Tf 3 Tr");
        let extra_text = "Hidden layer words over the scan ".repeat(8);
        let extra = format!("BT /F1 12 Tf 3 Tr 72 420 Td ({extra_text}) Tj ET\n");
        let text = format!("{SCAN_TEXT}\n{extra_text}");
        assert!(
            text.chars().filter(|c| !c.is_whitespace()).count() > MAX_NATIVE_NONSPACE,
            "the layer must be longer than the thin-layer limit"
        );
        (scanned_page_edited(hidden, &extra), text)
    }

    #[test]
    fn a_long_hidden_layer_over_a_prose_picture_is_judged_by_the_hidden_layer_probe_alone() {
        let (page, text) = long_hidden_layer_page();
        let pages = pages_of(&page, &text);
        assert_eq!(pages.long_hidden_layer, vec![1]);
        assert!(pages.margin_only.is_empty(), "the band rule must not read it");
        assert!(pages.sparse_body.is_empty());
        assert!(pages.hidden_layer.is_empty());
    }

    #[test]
    fn a_long_hidden_layer_without_a_prose_picture_is_not_a_candidate() {
        let text = "Hidden layer words without a picture ".repeat(8);
        assert!(text.chars().filter(|c| !c.is_whitespace()).count() > MAX_NATIVE_NONSPACE);
        let page = page_with_content(&format!("BT /F1 12 Tf 3 Tr 72 420 Td ({text}) Tj ET\n"));
        let pages = pages_of(&page, &text);
        assert!(pages.long_hidden_layer.is_empty());
        assert!(pages.margin_only.is_empty());
        assert!(pages.sparse_body.is_empty());
    }

    #[test]
    fn a_picture_with_no_text_layer_is_left_to_the_empty_page_route() {
        let without_text = |content: String| {
            content
                .lines()
                .filter(|line| !line.contains("Tj"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let page = scanned_page_edited(without_text, "");
        assert!(page.extract_spans(0).unwrap().is_empty(), "the page holds no text");
        let pages = pages_of(&page, "");
        assert!(pages.margin_only.is_empty() && pages.sparse_body.is_empty());
    }

    /// Margin lines of `total` non-space characters over three rows of outlines.
    fn outlined_rows_under_layer_of(total: usize) -> PdfDocument {
        let mut ops = String::new();
        for (line, y) in [780, 770, 760, 750].into_iter().enumerate() {
            let part = total.saturating_sub(line * 60).min(60);
            if part > 0 {
                ops += &text_at(y, &"x".repeat(part));
            }
        }
        page_with_content(&(ops + &outlined_rows_ops()))
    }

    #[test]
    fn outlined_rows_count_under_a_layer_of_200_characters_and_not_under_one_of_201() {
        assert_eq!(outline_rows(&outlined_rows_under_layer_of(200), 0, 0, false), Some(3));
        assert_eq!(outline_rows(&outlined_rows_under_layer_of(201), 0, 0, false), None);
    }

    #[test]
    fn outlined_rows_with_no_glyph_of_native_text_are_not_read() {
        let page = page_with_content(&outlined_rows_ops());
        assert!(page.extract_chars(0).unwrap().is_empty());
        assert_eq!(outline_rows(&page, 0, 0, false), None);
    }

    /// `count` pages that each hold the scan under its header and page number.
    fn scan_pages(count: usize) -> PdfDocument {
        let mut pdf = lopdf::Document::load_mem(SCAN).unwrap();
        let scan = pdf.get_pages()[&1];
        let page = pdf.get_object(scan).unwrap().as_dict().unwrap().clone();
        let parent = page.get(b"Parent").unwrap().as_reference().unwrap();
        let mut kids = vec![lopdf::Object::Reference(scan)];
        for _ in 1..count {
            kids.push(lopdf::Object::Reference(pdf.add_object(page.clone())));
        }
        let pages = pdf.get_object_mut(parent).unwrap().as_dict_mut().unwrap();
        pages.set("Count", i64::try_from(count).unwrap());
        pages.set("Kids", lopdf::Object::Array(kids));
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        PdfDocument::from_bytes(bytes).unwrap()
    }

    #[test]
    fn the_pictures_of_a_document_share_one_pixel_budget() {
        // Each picture holds 1,938,816 pixels: four fit the 8 Mi pixels of the document. The fifth has no
        // picture proof, and the measure of uncovered marks sends it.
        let doc = scan_pages(5);
        let text = [SCAN_TEXT; 5].join("\n");
        let boundaries: Vec<PageBoundary> = (0..5)
            .map(|page| PageBoundary {
                byte_start: page * (SCAN_TEXT.len() + 1),
                byte_end: page * (SCAN_TEXT.len() + 1) + SCAN_TEXT.len(),
                page_number: page as u32 + 1,
            })
            .collect();
        let pages = candidates(&doc, &ocr_config(), &text, &boundaries, &[]);
        assert_eq!(pages.margin_only, vec![1, 2, 3, 4, 5]);
        assert_eq!(
            pages.uncovered,
            vec![5],
            "the budget leaves the fifth picture to the measure"
        );
        assert!(pages.sparse_body.is_empty());
    }

    #[test]
    fn an_outlined_page_with_hidden_body_text_keeps_the_native_line_check() {
        let hidden = "BT /F1 12 Tf 3 Tr 72 500 Td (Hidden body line of the page) Tj ET\n";
        let page = page_with_content(&(hidden.to_owned() + &outlined_rows_ops()));
        let pages = pages_of(&page, "Hidden body line of the page");
        assert_eq!(pages.sparse_body, vec![1], "{:?}", pages.margin_only);
        assert!(pages.margin_only.is_empty());
    }
}
