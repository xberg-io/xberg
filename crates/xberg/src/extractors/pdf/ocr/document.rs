#[cfg(feature = "ocr-pipeline")]
use super::pipeline::filter_public_ocr_elements;
#[cfg(pdf_ocr)]
use super::rendering::{PageBoxPt, page_dimensions_pt};
#[cfg(feature = "ocr-pipeline")]
use super::scoring::{MIN_OCR_NATIVE_ALNUM_RETENTION_RATIO, NativeTextStats, evaluate_native_text_for_ocr};
#[cfg(feature = "ocr-pipeline")]
use crate::core::config::ExtractionConfig;
#[cfg(feature = "ocr-pipeline")]
use crate::core::config::OcrConfig;
#[cfg(feature = "ocr-pipeline")]
use crate::core::config::OcrQualityThresholds;

#[cfg(pdf_ocr)]
pub(super) fn normalize_mixed_ocr_document_page(doc: &mut crate::types::internal::InternalDocument, page_number: u32) {
    for element in &mut doc.elements {
        if !matches!(element.kind, crate::types::internal::ElementKind::PageBreak) {
            element.page = Some(page_number);
        }
    }
    for table in &mut doc.tables {
        table.page_number = page_number;
    }
    for image in &mut doc.images {
        image.page_number = Some(page_number);
    }
}
/// Height-axis points-per-pixel ratio for one page's raster, used to scale
/// `element.ocr_geometry`'s pixel-space quad-edge height into the font-size
/// resolver's PDF-points unit (see
/// [`crate::pdf::structure::adapters::OcrFontSizeScale`]). Falls back to a no-op
/// scale of `1.0` when there is no raster height to divide by, or the computed
/// ratio is not a finite positive number -- mirrors `ocr_points_per_pixel`'s same
/// guard, for the same reason: leave the pixel value unconverted rather than
/// fabricate a scale or divide by zero.
#[cfg(pdf_ocr)]
pub(super) fn mixed_route_geometry_points_per_pixel(page_height_pt: f32, image_height_px: u32) -> f32 {
    const NO_OP_POINTS_PER_PIXEL: f32 = 1.0;
    if image_height_px == 0 {
        return NO_OP_POINTS_PER_PIXEL;
    }
    let scale = page_height_pt / image_height_px as f32;
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        NO_OP_POINTS_PER_PIXEL
    }
}
/// Returns the assembled per-page document alongside the bare, unclassified paragraphs
/// used to build it -- the latter feeds [`extract_mixed_ocr_native`]'s document-global
/// heading/list heuristic pass, which needs every OCR'd page's paragraphs in hand at
/// once (see that function's own comments, and `extract_with_ocr_for_page`'s doc comment
/// on `skip_document_global_heuristic` for why a single page can't run this heuristic
/// itself).
#[cfg(pdf_ocr)]
pub(super) fn assemble_mixed_ocr_page_document(
    mut doc: crate::types::internal::InternalDocument,
    preserve_structure: bool,
    page_number: u32,
    page_height: u32,
    geometry_points_per_pixel: f32,
    margins: crate::pdf::native::text::PageMarginFractions,
) -> (
    crate::types::internal::InternalDocument,
    Vec<crate::pdf::structure::types::PdfParagraph>,
    OcrMarginFilterOutcome,
) {
    if preserve_structure {
        let outcome = filter_structured_ocr_page_by_page_margins(&mut doc, page_height as f32, margins);
        flip_document_bboxes_to_bottom_left(&mut doc, f64::from(page_height));
        normalize_mixed_ocr_document_page(&mut doc, page_number);
        return (doc, Vec::new(), outcome);
    }
    // `doc.elements[].bbox` is already in PDF points by the time this runs (the caller
    // rescales it via `rescale_ocr_bboxes_to_page_points` before calling this), and
    // `page_height` is the page's own height in points, so the bbox-height font-size
    // fallback needs no further scaling. `doc.elements[].ocr_geometry`, in contrast, is
    // NOT touched by that rescale -- it stays raw OCR raster pixels (see
    // `extraction::derive::OcrElement::geometry`'s documented raster-pixel-space
    // contract) -- so the quad-edge fallback (sceptre/paddle) still needs the real
    // points-per-pixel ratio for this page, `geometry_points_per_pixel`. See
    // `pdf::structure::adapters::OcrFontSizeScale` for why these can't share one scalar.
    let font_size_scale =
        crate::pdf::structure::adapters::OcrFontSizeScale::bbox_already_in_points(geometry_points_per_pixel);
    let mut paragraphs = crate::pdf::structure::adapters::ocr_doc_to_paragraphs(&doc, page_height, font_size_scale);
    let outcome = filter_ocr_paragraphs_by_page_margins(&mut paragraphs, page_height as f32, margins);
    if !paragraphs.is_empty() {
        let mut assembled = crate::pdf::structure::assemble_internal_document(
            vec![paragraphs.clone()],
            &doc.tables,
            Some(&doc.images),
            &[],
            &Default::default(),
        );
        copy_source_strip_frames(&doc.metadata, &mut assembled.metadata);
        assembled.processing_warnings = std::mem::take(&mut doc.processing_warnings);
        doc = assembled;
    }

    normalize_mixed_ocr_document_page(&mut doc, page_number);
    (doc, paragraphs, outcome)
}

/// Flat OCR-text document for a page whose backend produced tables or OCR elements
/// but no structured document.
///
/// Mirrors the paragraph shape of the raw-text fallback in `append_ocr_replacements`
/// so the page reads identically, while giving its assets a document to travel in.
///
/// OCR page text is normalized to LF first: backend output is not uniformly LF-only.
/// Tesseract emits LF, but the VLM backend (`crate::llm::vlm_ocr`) returns the model's
/// markdown verbatim out of an HTTP JSON body, which routinely carries `\r\n`. Splitting
/// raw would fold the entire page into a single block element (#316).
#[cfg(feature = "ocr-pipeline")]
pub(super) fn flat_ocr_page_document(text: &str) -> crate::types::internal::InternalDocument {
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    use crate::types::ocr_elements::OcrElementLevel;

    let mut doc = InternalDocument::new("pdf");
    let text = crate::extraction::transform::normalize_line_endings(text);
    for paragraph in text
        .split("\n\n")
        .map(str::trim)
        .filter(|paragraph| !paragraph.is_empty())
    {
        doc.push_element(InternalElement::text(
            ElementKind::OcrText {
                level: OcrElementLevel::Block,
            },
            paragraph,
            0,
        ));
    }
    doc
}
/// The text layer of each page whose layer is readable text, keyed by page number.
///
/// A page appears only when it has one valid, non-overlapping boundary and its layer passes the
/// garble clauses of the native-text gate (`native_layer_is_clean`). A caller keeps such a layer
/// beside OCR text that the noise verdict rejects or that confirms the layer. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(crate) fn clean_native_page_layers(
    native_text: &str,
    boundaries: &[crate::types::PageBoundary],
    pages: Option<&std::collections::HashSet<u32>>,
    thresholds: &OcrQualityThresholds,
) -> ahash::AHashMap<u32, String> {
    let mut page_counts = std::collections::HashMap::new();
    for boundary in boundaries {
        *page_counts.entry(boundary.page_number).or_insert(0usize) += 1;
    }
    let mut layers = ahash::AHashMap::new();
    for boundary in boundaries {
        if page_counts.get(&boundary.page_number) != Some(&1)
            || pages.is_some_and(|p| !p.contains(&boundary.page_number))
        {
            continue;
        }
        let Some(layer) = native_text.get(boundary.byte_start..boundary.byte_end) else {
            continue;
        };
        // The layer keeps its markers: a row is matched against OCR rows with each marker run read
        // as an unknown run, and the markers are stripped only from the rows put first. ~keep
        if super::scoring::native_layer_is_clean(layer, thresholds) {
            layers.insert(boundary.page_number, layer.trim().to_string());
        }
    }
    layers
}

/// Marker-bearing source is only an ink-proof candidate, never an ordinary clean layer. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) fn marker_native_ink_layers(
    native_text: &str,
    boundaries: &[crate::types::PageBoundary],
    selected: &std::collections::HashSet<u32>,
    page_count: usize,
    thresholds: &OcrQualityThresholds,
) -> ahash::AHashMap<u32, String> {
    let mut ordered = boundaries.iter().collect::<Vec<_>>();
    ordered.sort_unstable_by_key(|boundary| boundary.byte_start);
    let mut seen = std::collections::HashSet::new();
    let mut excluded = std::collections::HashSet::new();
    let mut previous: Option<&crate::types::PageBoundary> = None;
    for boundary in ordered {
        if !seen.insert(boundary.page_number) {
            excluded.insert(boundary.page_number);
        }
        if let Some(previous) = previous
            && boundary.byte_start < previous.byte_end
        {
            excluded.extend([previous.page_number, boundary.page_number]);
        }
        if previous.is_none_or(|previous| boundary.byte_end > previous.byte_end) {
            previous = Some(boundary);
        }
    }
    let mut layers = ahash::AHashMap::new();
    for boundary in boundaries {
        if boundary.page_number == 0
            || boundary.page_number as usize > page_count
            || !selected.contains(&boundary.page_number)
            || excluded.contains(&boundary.page_number)
        {
            continue;
        }
        let Some(layer) = native_text.get(boundary.byte_start..boundary.byte_end) else {
            continue;
        };
        let mut cleaned = layer.to_owned();
        if super::super::unmapped_glyphs::strip_native_fragment(&mut cleaned) > 0
            && native_layer_decodes_cleanly(&cleaned, thresholds)
        {
            layers.insert(boundary.page_number, layer.to_owned());
        }
    }
    layers
}

#[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
#[path = "marker_native_ink_layers_tests.rs"]
mod marker_native_ink_layers_tests;

/// Native rows without an equal whole OCR row, consuming each OCR occurrence once. Case and
/// whitespace may differ; signs, units, punctuation and order remain source evidence. A native row
/// put first takes with it the unused OCR row that misreads it best of the few nearest to it in
/// length, so that row is not printed (`MisreadCandidates::take_best`). ~keep
#[cfg(feature = "ocr-pipeline")]
pub(crate) fn layer_lines_absent_from_ocr<'a>(layer: &'a str, ocr_text: &str) -> Option<RowsToRestore<'a>> {
    let paired = pair_layer_rows(layer, ocr_text, None);
    let mut restore = RowsToRestore::default();
    for (row, pair) in paired.rows.iter().zip(&paired.pairs) {
        match pair {
            Some((_, RowPairing::Equal)) => {}
            Some((
                at,
                RowPairing::Formatted
                | RowPairing::Table
                | RowPairing::Lacking
                | RowPairing::Redrawn
                | RowPairing::Misread,
            )) => {
                restore.misread.push(paired.misread_row(*at, row));
                restore.rows.push(*row);
            }
            None => restore.rows.push(*row),
        }
    }
    (!restore.rows.is_empty()).then_some(restore)
}
/// How a native row took its OCR row. ~keep
#[cfg(feature = "ocr-pipeline")]
#[derive(Clone, Copy, Debug, PartialEq)]
enum RowPairing {
    /// Equal keys, or the pattern of a marked row. ~keep
    Equal,
    /// Equal once the OCR row reads as Markdown text (`markdown_text_key`). ~keep
    Formatted,
    /// Equal once a table row of the OCR text reads as Markdown text: it covers the native row and stays. ~keep
    Table,
    /// The OCR row text lacks only characters of the native row that are no letter or digit. ~keep
    Lacking,
    /// The OCR row is a second reading of the native row: every word of it reads the layer words under it, one
    /// with letters where the layer drew marks alone, and lies on glyph ink of the text layer over a flat ground
    /// (`BandPage::redrawn`), and its letters and digits hold those of the native row as one run. It leaves as a
    /// lacking row does. ~keep
    Redrawn,
    /// The OCR row misreads the native row (`MisreadCandidates::take_best`). ~keep
    Misread,
}
/// The page a band pairing reads: whether its OCR page is structured, and the keys of its OCR rows that read
/// only ink the text layer drew over a flat ground. ~keep
#[cfg(feature = "ocr-pipeline")]
#[derive(Clone, Copy)]
pub(crate) struct BandPage<'a> {
    pub(crate) structured: bool,
    pub(crate) redrawn: &'a ahash::AHashSet<String>,
}
/// The source rows of a layer and, for each, the OCR row it took and how. ~keep
#[cfg(feature = "ocr-pipeline")]
struct PairedRows<'a> {
    rows: Vec<&'a str>,
    pairs: Vec<Option<(usize, RowPairing)>>,
    lines: Vec<usize>,
    ocr: Vec<String>,
}
#[cfg(feature = "ocr-pipeline")]
impl PairedRows<'_> {
    fn misread_row(&self, at: usize, row: &str) -> MisreadOcrRow {
        MisreadOcrRow::at_line(self.lines[at], &self.ocr[at], line_key(row))
    }
}
/// Pairs each source row of `layer` with one OCR occurrence at most, and each OCR occurrence with one
/// row at most: equal rows first, then marked rows, then (on a band page) the Markdown, lacking and redrawn
/// passes, then misreads. `band` is `None` off the band rule. On a band page it holds `structured` and the
/// redrawn OCR rows of the page. There a native row with a literal pipe pairs by key only with an OCR row that
/// holds a pipe in its cell text (the outer pipes of a table row are delimiters), since a pipe the OCR row
/// lacks is native content; and when `structured` is true, a table row of the OCR text (a row that opens and
/// ends with a pipe) is no plain row: no pass that lets an OCR row leave takes it, and only the table pass
/// lets it cover a native row. ~keep
#[cfg(feature = "ocr-pipeline")]
fn pair_layer_rows<'a>(layer: &'a str, ocr_text: &str, band: Option<BandPage<'_>>) -> PairedRows<'a> {
    let raw: Vec<&str> = ocr_text.lines().collect();
    let (lines, ocr): (Vec<usize>, Vec<String>) = raw
        .iter()
        .map(|line| line_key(line))
        .enumerate()
        .filter(|(_, key)| !key.is_empty())
        .unzip();
    let mut unused: ahash::AHashMap<&str, std::collections::VecDeque<usize>> = ahash::AHashMap::new();
    for (at, line) in ocr.iter().enumerate() {
        unused.entry(line.as_str()).or_default().push_back(at);
    }
    let rows: Vec<&str> = layer_source_rows(layer).collect();
    let keys: Vec<String> = rows.iter().map(|row| line_key(row)).collect();
    let markers = list_marker_tokens(&rows);
    let structured = band.is_some_and(|band| band.structured);
    let table_shaped = |at: usize| {
        let row = raw[lines[at]].trim();
        row.len() > 1 && row.starts_with('|') && row.ends_with('|')
    };
    let cell_text_holds_pipe = |at: usize| {
        let row = raw[lines[at]].trim();
        let cells = if table_shaped(at) { &row[1..row.len() - 1] } else { row };
        cells.contains('|')
    };
    let holds_pipe = |row: usize, at: usize| band.is_none() || !rows[row].contains('|') || cell_text_holds_pipe(at);
    // On a band page a row and an OCR row with the same key and the same pipe in the cell text are one
    // reading: such pairs are made first, so a row without a pipe does not take the OCR row of a row
    // with one. ~keep
    let same_pipe = |row: usize, at: usize| band.is_none() || rows[row].contains('|') == cell_text_holds_pipe(at);
    let mut used = vec![false; ocr.len()];
    let mut pairs = vec![None; rows.len()];
    for literal in [true, false] {
        for (row, key) in keys.iter().enumerate() {
            let Some(queue) = unused.get_mut(key.as_str()) else {
                continue;
            };
            if pairs[row].is_some() {
                continue;
            }
            if let Some(at) = queue
                .iter()
                .position(|at| {
                    !(structured && table_shaped(*at)) && holds_pipe(row, *at) && (!literal || same_pipe(row, *at))
                })
                .and_then(|place| queue.remove(place))
            {
                used[at] = true;
                pairs[row] = Some((at, RowPairing::Equal));
            }
        }
    }
    let patterns: Vec<Option<regex::Regex>> = keys
        .iter()
        .zip(&pairs)
        .map(|(key, pair)| pair.is_none().then(|| marked_row_pattern(key, true)).flatten())
        .collect();
    pair_free_rows(
        &mut pairs,
        &mut used,
        RowPairing::Equal,
        |row| patterns[row].is_some(),
        |row, at| patterns[row].as_ref().is_some_and(|pattern| pattern.is_match(&ocr[at])),
    );
    pair_free_rows(
        &mut pairs,
        &mut used,
        RowPairing::Equal,
        |row| {
            band.is_none()
                && keys[row]
                    .split_once(' ')
                    .is_some_and(|(leading, _)| markers.contains_key(leading))
        },
        |row, at| list_marker_covers(&keys[row], &ocr[at], &markers),
    );
    if let Some(band) = band {
        let structured = band.structured;
        let text: Vec<String> = ocr.iter().map(|key| markdown_text_key(key)).collect();
        let table_row = |at: usize| structured && table_shaped(at);
        let leaves = |at: usize| !table_row(at);
        pair_free_rows(
            &mut pairs,
            &mut used,
            RowPairing::Formatted,
            |_| true,
            |row, at| leaves(at) && text[at] == keys[row] && holds_pipe(row, at),
        );
        pair_free_rows(
            &mut pairs,
            &mut used,
            RowPairing::Lacking,
            |_| true,
            |row, at| leaves(at) && lacks_only_marks(&text[at], &keys[row]),
        );
        // The letters of a redrawn row beyond the layer words lie where the layer drew marks alone: they are
        // those marks read as letters, whatever letters the engine chose. The words of the read hold no
        // Markdown escape, so a row is known by its text as Markdown too. ~keep
        let redrawn = |at: usize| band.redrawn.contains(&ocr[at]) || band.redrawn.contains(&text[at]);
        pair_free_rows(
            &mut pairs,
            &mut used,
            RowPairing::Redrawn,
            |_| true,
            |row, at| leaves(at) && redrawn(at) && holds_native_run(&ocr[at], &keys[row]),
        );
        pair_free_rows(
            &mut pairs,
            &mut used,
            RowPairing::Table,
            |_| structured,
            |row, at| table_row(at) && text[at] == keys[row] && holds_pipe(row, at),
        );
        for (at, taken) in used.iter_mut().enumerate() {
            *taken |= !leaves(at);
        }
    }
    let candidates = MisreadCandidates::new(ocr.iter().map(String::as_str));
    let mut pool = candidates.pool(&used);
    for (row, key) in keys.iter().enumerate() {
        if pairs[row].is_none()
            && let Some(at) = candidates.take_best(&mut pool, &NativeRow::new(key, true), row)
        {
            pairs[row] = Some((at, RowPairing::Misread));
        }
    }
    PairedRows {
        rows,
        pairs,
        lines,
        ocr,
    }
}
/// Gives each row with no pair that `wants` a read the first free OCR occurrence that `matches` it. A
/// row that wants none compares with no OCR row. ~keep
#[cfg(feature = "ocr-pipeline")]
fn pair_free_rows(
    pairs: &mut [Option<(usize, RowPairing)>],
    used: &mut [bool],
    pairing: RowPairing,
    wants: impl Fn(usize) -> bool,
    matches: impl Fn(usize, usize) -> bool,
) {
    for (row, pair) in pairs.iter_mut().enumerate() {
        if pair.is_some() || !wants(row) {
            continue;
        }
        let compared = |at: usize| {
            #[cfg(test)]
            FREE_ROW_COMPARISONS.with(|calls| calls.set(calls.get() + 1));
            matches(row, at)
        };
        if let Some(at) = (0..used.len()).find(|at| !used[*at] && compared(*at)) {
            used[at] = true;
            *pair = Some((at, pairing));
        }
    }
}
/// The native rows to put first on a page, and the OCR rows that misread one of them, which are
/// not printed beside it. ~keep
#[cfg(feature = "ocr-pipeline")]
#[derive(Debug, Default, PartialEq)]
pub(crate) struct RowsToRestore<'a> {
    pub(crate) rows: Vec<&'a str>,
    pub(crate) misread: Vec<MisreadOcrRow>,
}
/// One OCR row that misreads a native row put first: the page it was matched on (`None` for a
/// one-page document), the index of its line in the page's OCR text, and its key (`line_key`).
/// A boxed row also carries its page-point geometry for the structured view. ~keep
#[cfg(feature = "ocr-pipeline")]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MisreadOcrRow {
    pub(crate) page: Option<u32>,
    pub(crate) line: Option<usize>,
    pub(crate) bbox: Option<LineBox>,
    pub(crate) key: String,
    pub(crate) native_key: String,
}
#[cfg(feature = "ocr-pipeline")]
impl MisreadOcrRow {
    fn at_line(line: usize, key: &str, native_key: String) -> Self {
        Self {
            page: None,
            line: Some(line),
            bbox: None,
            key: key.to_string(),
            native_key,
        }
    }
}
/// The least similarity of the folded characters of two rows at which an OCR row reads as a
/// misread of a native row. ~keep
#[cfg(feature = "ocr-pipeline")]
const MISREAD_ROW_SIMILARITY: f64 = 0.9;
#[cfg(all(test, feature = "ocr-pipeline"))]
thread_local! {
    /// How many row similarity tests this thread ran: the work a page's misread matching costs. ~keep
    pub(crate) static MISREAD_SIMILARITY_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many OCR rows the native rows of this thread read as misread candidates: only rows whose
    /// length can reach the similarity count. ~keep
    pub(crate) static MISREAD_CANDIDATES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many (native row, OCR row) pairs the passes for rows without a pair of this thread compared. ~keep
    pub(crate) static FREE_ROW_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many lines of the structured page this thread keyed to count the lines of one row. ~keep
    pub(crate) static STRUCTURED_LINES_KEYED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
/// The parts of a row that the misread test compares: its letters and digits with case,
/// punctuation and whitespace folded away, their count, its letter runs (`letter_runs`) and its
/// tokens that hold a numeric character (a digit, `²`). ~keep
#[cfg(feature = "ocr-pipeline")]
struct RowShape {
    folded: String,
    length: usize,
    runs: Vec<String>,
    numbers: Vec<String>,
}
#[cfg(feature = "ocr-pipeline")]
impl RowShape {
    fn new(text: &str) -> Self {
        let folded: String = text
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        let numbers = text
            .split_whitespace()
            .filter(|token| token.chars().any(char::is_numeric))
            .map(str::to_owned)
            .collect();
        Self {
            length: folded.chars().count(),
            folded,
            runs: letter_runs(text),
            numbers,
        }
    }
}
/// The highest similarity that two folded rows of these lengths can reach: the edit distance is at
/// least the difference of the lengths. ~keep
#[cfg(feature = "ocr-pipeline")]
fn similarity_bound(native: usize, read: usize) -> f64 {
    let longer = native.max(read);
    1.0 - (longer - native.min(read)) as f64 / longer.max(1) as f64
}
/// A native row as the misread test reads it, built once per row: its readable text without
/// lost-glyph markers, and the pattern of a row that glued the read of a lost symbol glyph at a
/// word edge to the word (`glued_symbol_row_pattern`), such as `oyes no` for `<s>yes no`. `whole`
/// as for `marked_row_pattern`. ~keep
#[cfg(feature = "ocr-pipeline")]
struct NativeRow {
    shape: RowShape,
    runs: ahash::AHashSet<String>,
    tokens: ahash::AHashSet<String>,
    glued: Option<regex::Regex>,
}
#[cfg(feature = "ocr-pipeline")]
impl NativeRow {
    fn new(key: &str, whole: bool) -> Self {
        let native = super::super::unmapped_glyphs::readable_text(key);
        let shape = RowShape::new(&native);
        Self {
            runs: shape.runs.iter().cloned().collect(),
            tokens: native.split_whitespace().map(str::to_owned).collect(),
            shape,
            glued: glued_symbol_row_pattern(key, whole),
        }
    }
    /// The score at which the OCR row `ocr_key` misreads this row, or `None`: its similarity, or
    /// `MISREAD_ROW_SIMILARITY` for a row that only the glued pattern matches. ~keep
    fn misread_score(&self, ocr_key: &str, ocr: &RowShape) -> Option<f64> {
        self.similarity(ocr).or_else(|| {
            self.glued
                .as_ref()
                .is_some_and(|pattern| pattern.is_match(ocr_key))
                .then_some(MISREAD_ROW_SIMILARITY)
        })
    }
    /// The similarity of an OCR row that misreads this row, or `None`. The two rows must agree on
    /// their folded characters to a similarity of at least `MISREAD_ROW_SIMILARITY` (`cm3` reads
    /// as `cm’`); every letter word of the OCR row, one letter included, must be in the native row,
    /// so the OCR row adds no word that the native row lacks; and every numeric token of the OCR
    /// row must be a token of the native row, sign and unit included, so `Total 100` is no misread
    /// of `Total -100` and both rows print. The length, word and number checks run first: each is
    /// cheap, and the edit distance runs only for a pair that passes them. ~keep
    fn similarity(&self, ocr: &RowShape) -> Option<f64> {
        let (native, read) = (self.shape.length, ocr.length);
        if native == 0 || read == 0 || similarity_bound(native, read) < MISREAD_ROW_SIMILARITY {
            return None;
        }
        if !ocr.runs.iter().all(|run| self.runs.contains(run))
            || !ocr.numbers.iter().all(|token| self.tokens.contains(token))
        {
            return None;
        }
        #[cfg(test)]
        MISREAD_SIMILARITY_CALLS.with(|calls| calls.set(calls.get() + 1));
        let score = strsim::normalized_levenshtein(&self.shape.folded, &ocr.folded);
        (score >= MISREAD_ROW_SIMILARITY).then_some(score)
    }
}
/// How many unused OCR rows one native row reads for its misread: half of them the rows nearest
/// to it in folded length, the rest the rows nearest to its place in reading order. The cap bounds
/// the work of a page to this many similarity tests per native row, whatever its rows. ~keep
#[cfg(feature = "ocr-pipeline")]
const MISREAD_CANDIDATE_CAP: usize = 16;
/// The OCR rows of a page that a native row can misread, each read once. ~keep
#[cfg(feature = "ocr-pipeline")]
struct MisreadCandidates<'k> {
    keys: Vec<&'k str>,
    shapes: Vec<RowShape>,
}
/// The OCR rows that no native row has taken yet, by `(folded length, row)` and by row: a native
/// row reads the rows nearest to its own length and place, and the row it takes leaves the pool. ~keep
#[cfg(feature = "ocr-pipeline")]
struct MisreadPool {
    by_length: std::collections::BTreeSet<(usize, usize)>,
    by_place: std::collections::BTreeSet<usize>,
}
#[cfg(feature = "ocr-pipeline")]
impl<'k> MisreadCandidates<'k> {
    fn new(keys: impl IntoIterator<Item = &'k str>) -> Self {
        let keys: Vec<&str> = keys.into_iter().collect();
        let shapes: Vec<RowShape> = keys.iter().map(|key| RowShape::new(key)).collect();
        Self { keys, shapes }
    }
    /// Whether OCR row `at` misreads `native`. ~keep
    fn misreads(&self, native: &NativeRow, at: usize) -> bool {
        native.misread_score(self.keys[at], &self.shapes[at]).is_some()
    }
    /// Take OCR row `at` out of `pool` after another pass claimed it. ~keep
    fn release(&self, pool: &mut MisreadPool, at: usize) {
        pool.by_length.remove(&(self.shapes[at].length, at));
        pool.by_place.remove(&at);
    }
    /// The OCR rows that `used` leaves free, for the native rows that look for their misread. ~keep
    fn pool(&self, used: &[bool]) -> MisreadPool {
        let by_place: std::collections::BTreeSet<usize> = (0..self.shapes.len())
            .filter(|at| !used.get(*at).copied().unwrap_or(true))
            .collect();
        let by_length = by_place.iter().map(|&at| (self.shapes[at].length, at)).collect();
        MisreadPool { by_length, by_place }
    }
    /// The OCR row of `pool` that misreads `native` best, taken out of the pool. A native row reads
    /// at most `MISREAD_CANDIDATE_CAP` rows. The first half are the rows of the lengths nearest to
    /// its folded length (the longer on a tie); only lengths that can reach the similarity count,
    /// unless it has a glued pattern, which ignores the length. The rest are the rows nearest to
    /// `row`, its place in reading order. Of the rows read, the highest score wins, then the least
    /// distance from `row`. ~keep
    fn take_best(&self, pool: &mut MisreadPool, native: &NativeRow, row: usize) -> Option<usize> {
        let length = native.shape.length;
        let glued = native.glued.is_some();
        let reaches = |read: usize| glued || similarity_bound(length, read) >= MISREAD_ROW_SIMILARITY;
        let mut read: Vec<usize> = Vec::with_capacity(MISREAD_CANDIDATE_CAP);
        let mut longer = pool.length_from(length).filter(|next| reaches(*next));
        let mut shorter = pool.length_below(length).filter(|next| reaches(*next));
        while read.len() < MISREAD_CANDIDATE_CAP / 2 {
            let level = match (longer, shorter) {
                (Some(long), Some(short)) if long - length > length - short => short,
                (Some(long), _) => long,
                (None, Some(short)) => short,
                (None, None) => break,
            };
            let room = MISREAD_CANDIDATE_CAP / 2 - read.len();
            read.extend(pool.at_length(level).take(room));
            if level >= length {
                longer = pool.length_above(level).filter(|next| reaches(*next));
            } else {
                shorter = pool.length_below(level).filter(|next| reaches(*next));
            }
        }
        let room = MISREAD_CANDIDATE_CAP - read.len();
        let near: Vec<usize> = pool
            .nearest_in_place(row)
            .filter(|at| !read.contains(at))
            .take(room)
            .collect();
        read.extend(near);
        let mut best: Option<(f64, usize, usize)> = None;
        for at in read {
            if !reaches(self.shapes[at].length) {
                continue;
            }
            #[cfg(test)]
            MISREAD_CANDIDATES_READ.with(|count| count.set(count.get() + 1));
            let Some(score) = native.misread_score(self.keys[at], &self.shapes[at]) else {
                continue;
            };
            let distance = row.abs_diff(at);
            if best.is_none_or(|(top, near, _)| score > top || (score == top && distance < near)) {
                best = Some((score, distance, at));
            }
        }
        let (_, _, at) = best?;
        pool.by_length.remove(&(self.shapes[at].length, at));
        pool.by_place.remove(&at);
        Some(at)
    }
}
#[cfg(feature = "ocr-pipeline")]
impl MisreadPool {
    /// The least folded length in the pool that is `length` or more. ~keep
    fn length_from(&self, length: usize) -> Option<usize> {
        self.by_length.range((length, 0)..).next().map(|(read, _)| *read)
    }
    /// The least folded length in the pool above `length`. ~keep
    fn length_above(&self, length: usize) -> Option<usize> {
        length.checked_add(1).and_then(|next| self.length_from(next))
    }
    /// The greatest folded length in the pool below `length`. ~keep
    fn length_below(&self, length: usize) -> Option<usize> {
        self.by_length.range(..(length, 0)).next_back().map(|(read, _)| *read)
    }
    /// The rows of folded length `length`, in reading order. ~keep
    fn at_length(&self, length: usize) -> impl Iterator<Item = usize> + '_ {
        self.by_length
            .range((length, 0)..=(length, usize::MAX))
            .map(|(_, at)| *at)
    }
    /// The rows of the pool, the nearest to `row` first. ~keep
    fn nearest_in_place(&self, row: usize) -> impl Iterator<Item = usize> + '_ {
        nearest_first(
            row,
            self.by_place.range(row..).copied(),
            self.by_place.range(..row).rev().copied(),
        )
    }
}
/// The rows of `after` (from `row` up) and `before` (from below `row` down), merged so that the
/// nearest to `row` comes first, the earlier on a tie. ~keep
#[cfg(feature = "ocr-pipeline")]
fn nearest_first(
    row: usize,
    after: impl Iterator<Item = usize>,
    before: impl Iterator<Item = usize>,
) -> impl Iterator<Item = usize> {
    let (mut after, mut before) = (after.peekable(), before.peekable());
    std::iter::from_fn(move || match (after.peek(), before.peek()) {
        (Some(&late), Some(&early)) if late - row >= row - early => before.next(),
        (Some(_), _) => after.next(),
        (None, _) => before.next(),
    })
}
/// The runs of letters in a text, lowercase, one letter included: `12 cm3` holds the one run `cm`,
/// and `c total` the runs `c` and `total`. ~keep
#[cfg(feature = "ocr-pipeline")]
fn letter_runs(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphabetic())
        .filter(|run| !run.is_empty())
        .map(str::to_lowercase)
        .collect()
}
/// The OCR rows of a page that plain OCR text holds, by row key (`line_key`): an OCR row that
/// misreads a native row leaves the page only when one of these holds it. A row inside a table
/// cell, a heading, an annotated or an anchored element stays beside the native row. Without a
/// structured document every row of the OCR text is plain. `page` is the page the rows come
/// from, `None` for every page of a one-page document. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(crate) struct PlainOcrRows {
    page: Option<u32>,
    rows: Option<KeyCounts>,
}
#[cfg(feature = "ocr-pipeline")]
impl PlainOcrRows {
    /// Every OCR row is plain: the page has no structured document. ~keep
    pub(crate) fn every() -> Self {
        Self { page: None, rows: None }
    }
    /// The rows of the unannotated OCR text elements of `page` in `doc`, or of every page when
    /// `page` is `None`. `None` for `doc` is a page without a structured document. ~keep
    pub(crate) fn of_page(doc: Option<&crate::types::internal::InternalDocument>, page: Option<u32>) -> Self {
        let Some(doc) = doc else {
            return Self::every();
        };
        let keys = doc
            .elements
            .iter()
            .filter(|element| page.is_none_or(|page| element.page == Some(page)))
            .filter(|element| unannotated_ocr_text(element))
            .flat_map(|element| element.text.lines().map(line_key));
        Self {
            page,
            rows: Some(KeyCounts::new(keys)),
        }
    }
    /// Whether a plain OCR row has the key, which then spends that row. ~keep
    fn take(&mut self, key: &str) -> bool {
        match &mut self.rows {
            None => true,
            Some(counts) => counts.take(key),
        }
    }
}
/// The source rows of a layer: trimmed, and holding a character that is not a lost-glyph marker.
/// A row of markers alone has no text to restore and reads as no OCR row. ~keep
#[cfg(feature = "ocr-pipeline")]
fn layer_source_rows(layer: &str) -> impl Iterator<Item = &str> {
    layer.lines().map(str::trim).filter(|line| {
        line.chars()
            .any(|c| !c.is_whitespace() && !super::super::unmapped_glyphs::is_lost_glyph(c))
    })
}
/// The pattern an OCR row key must match to read a marked layer row key: each run of markers is one
/// unknown run of characters with no space inside it, which may be empty and takes the space on
/// each side of it. So `approved <m> the` reads as `approved - the` and as `approved the`, and
/// `nor<m>hern` reads as `northern`. A run of symbol-font markers at a word edge (`<s>yes`,
/// `yes <s>`) is a glyph that is no letter of the word: it reads as one optional whole OCR token,
/// so `o yes` and `yes` read `<s>yes` and `oyes` does not. Every other character must be equal and
/// in order. `whole` anchors the pattern at both ends of the OCR row; otherwise it may match any
/// run of whole words inside it. `None` for a key without a marker. ~keep
#[cfg(feature = "ocr-pipeline")]
fn marked_row_pattern(key: &str, whole: bool) -> Option<regex::Regex> {
    marked_row_pattern_reading(key, whole, false)
}
/// The pattern of a marked row key with each symbol run read as a text run, which lets an OCR row
/// glue the glyph's read to a word: that row is the misread of the native row, not its cover.
/// `None` for a key without a symbol run. ~keep
#[cfg(feature = "ocr-pipeline")]
fn glued_symbol_row_pattern(key: &str, whole: bool) -> Option<regex::Regex> {
    key.contains(super::super::unmapped_glyphs::LOST_SYMBOL_GLYPH_MARKER)
        .then(|| marked_row_pattern_reading(key, whole, true))
        .flatten()
}
/// A literal of a marked row pattern whose `1`, `i` and `l` match the OCR confusions a read makes
/// between a digit one and a letter. ~keep
#[cfg(feature = "ocr-pipeline")]
fn ocr_confusable_literal(literal: &str) -> String {
    let mut out = String::new();
    for ch in literal.chars() {
        match ch {
            '1' | 'i' | 'l' => out.push_str("[1il]"),
            _ => out.push_str(&regex::escape(&ch.to_string())),
        }
    }
    out
}

#[cfg(feature = "ocr-pipeline")]
fn marked_row_pattern_reading(key: &str, whole: bool, symbols_glue: bool) -> Option<regex::Regex> {
    const UNKNOWN_RUN: &str = " ?[^ ]* ?";
    let is_lost_glyph = super::super::unmapped_glyphs::is_lost_glyph;
    let symbol_marker = super::super::unmapped_glyphs::LOST_SYMBOL_GLYPH_MARKER;
    if !key.contains(is_lost_glyph) {
        return None;
    }
    let mut pattern = String::from(if whole { "^" } else { "(?:^| )" });
    let mut rest = key.trim();
    while let Some(start) = rest.find(is_lost_glyph) {
        let end = rest[start..]
            .find(|c: char| !is_lost_glyph(c))
            .map_or(rest.len(), |run| start + run);
        let (before, run, after) = (&rest[..start], &rest[start..end], &rest[end..]);
        let at_word_edge = before.is_empty() || before.ends_with(' ') || after.is_empty() || after.starts_with(' ');
        pattern.push_str(&ocr_confusable_literal(before.trim()));
        let token = if before.trim().is_empty() {
            "(?:[^ ]+ )?"
        } else if after.trim().is_empty() {
            "(?: [^ ]+)?"
        } else {
            "(?: [^ ]+)? "
        };
        let symbol = run.chars().all(|c| c == symbol_marker);
        pattern.push_str(if symbol && at_word_edge && !symbols_glue {
            token
        } else {
            UNKNOWN_RUN
        });
        rest = after;
    }
    pattern.push_str(&ocr_confusable_literal(rest.trim()));
    pattern.push_str(if whole { "$" } else { "(?: |$)" });
    regex::Regex::new(&pattern).ok()
}
/// The whole words of a text: runs of letters and digits, lowercase. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(super) fn whole_words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
}
/// The share of a layer's words that the OCR text of the same page must hold before the OCR read
/// confirms the layer. A layer whose glyphs map to the wrong letters shares almost no whole word
/// with an OCR read of the page; a correct layer shares most of them, less what the OCR
/// misreads. ~keep
#[cfg(feature = "ocr-pipeline")]
const MIN_LAYER_WORD_SHARE_READ_BY_OCR: f64 = 0.5;
/// How many distinct numbers a layer without a word with a letter needs before the OCR text can
/// confirm it. A figure or two on the page can occur in any OCR text by chance; a table of
/// numbers cannot. ~keep
#[cfg(feature = "ocr-pipeline")]
const MIN_NUMBER_ONLY_LAYER_WORDS: usize = 3;
/// Whether the OCR text of a page confirms its text layer: the OCR text holds at least half of all
/// the layer's words, and at least half of its words with a letter, and the layer passes the
/// per-page quality check. The share of all words keeps a few lettered words from confirming a
/// layer of other numbers; the share of lettered words keeps the right numbers of a wrong-letter
/// layer from confirming it. A layer with no word with a letter needs three distinct numbers. The
/// quality check runs last, and only for a layer that the words confirm. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(crate) fn ocr_confirms_layer(layer: &str, ocr_text: &str, thresholds: &OcrQualityThresholds) -> bool {
    let layer = super::super::unmapped_glyphs::readable_text(layer);
    let all_words: std::collections::HashSet<String> = whole_words(&layer).collect();
    let lettered: std::collections::HashSet<String> = all_words
        .iter()
        .filter(|word| word.chars().any(char::is_alphabetic))
        .cloned()
        .collect();
    if lettered.is_empty() && all_words.len() < MIN_NUMBER_ONLY_LAYER_WORDS {
        return false;
    }
    let ocr_words: std::collections::HashSet<String> = whole_words(ocr_text).collect();
    let holds_half = |words: &std::collections::HashSet<String>| {
        let read = words.iter().filter(|word| ocr_words.contains(*word)).count();
        read as f64 >= MIN_LAYER_WORD_SHARE_READ_BY_OCR * words.len() as f64
    };
    holds_half(&all_words)
        && holds_half(&lettered)
        && !evaluate_native_text_for_ocr(&layer, Some(1), thresholds).fallback
}
/// Whether the OCR text holds at least half of the layer's words with a letter: the letter share
/// of `ocr_confirms_layer` without its share of all words and its quality check, so numbers the
/// read dropped do not count against it. A layer with no word with a letter never passes. ~keep
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) fn ocr_holds_layer_letters(layer: &str, ocr_text: &str) -> bool {
    let lettered: std::collections::HashSet<String> = whole_words(layer)
        .filter(|word| word.chars().any(char::is_alphabetic))
        .collect();
    if lettered.is_empty() {
        return false;
    }
    let ocr_words: std::collections::HashSet<String> = whole_words(ocr_text).collect();
    let read = lettered.iter().filter(|word| ocr_words.contains(*word)).count();
    read as f64 >= MIN_LAYER_WORD_SHARE_READ_BY_OCR * lettered.len() as f64
}
#[cfg(pdf_ocr)]
pub(super) fn unique_literal_embedding(native: &str, read: &str) -> bool {
    let native: Vec<_> = native.split_whitespace().collect();
    let read: Vec<_> = read.split_whitespace().collect();
    if read.is_empty() {
        return false;
    }
    let mut earliest = Vec::with_capacity(read.len());
    let mut cursor = 0;
    for token in &read {
        let Some(relative) = native[cursor..].iter().position(|value| value == token) else {
            return false;
        };
        cursor += relative;
        earliest.push(cursor);
        cursor += 1;
    }
    let mut end = native.len();
    for (index, token) in read.iter().enumerate().rev() {
        let Some(position) = native[..end].iter().rposition(|value| value == token) else {
            return false;
        };
        if position != earliest[index] {
            return false;
        }
        end = position;
    }
    true
}

#[cfg(pdf_ocr)]
fn literal_rows(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect()
}

#[cfg(pdf_ocr)]
fn rows_follow_box_inventory(rows: &[String], boxes: &[LineAt]) -> bool {
    rows.len() == boxes.len() && rows.iter().zip(boxes).all(|(text, row)| line_key(text) == row.key)
}

#[cfg(pdf_ocr)]
fn every_ocr_row_has_one_native_owner(native: &[String], read: &[String], boxes: &PageLineBoxes) -> bool {
    let index = OcrRowIndex::new(&boxes.layer);
    let mut used = vec![false; boxes.layer.len()];
    for (row, text) in boxes.ocr.iter().zip(read) {
        let mut owners = index
            .band(&row.bbox)
            .filter(|at| native[*at] == *text && boxes.layer[*at].bbox.owns(&row.bbox));
        let Some(owner) = owners.next() else {
            return false;
        };
        if owners.next().is_some() || used[owner] {
            return false;
        }
        used[owner] = true;
    }
    true
}

/// A layer with no garbage or undecodable character that passes the garble clauses of the
/// native-text gate: the glyph-to-Unicode mapping shows no sign of being broken. ~keep
#[cfg(pdf_ocr)]
pub(super) fn native_layer_decodes_cleanly(layer: &str, thresholds: &OcrQualityThresholds) -> bool {
    let stats = NativeTextStats::compute(layer, thresholds);
    stats.garbage_char_count == 0
        && stats.undecodable_ratio <= 0.0
        && super::scoring::native_layer_is_clean(layer, thresholds)
}

/// A native page can replace OCR only when every literal occurrence has a unique ordered
/// source match and every OCR row belongs to that same native row geometrically. ~keep
#[cfg(pdf_ocr)]
pub(super) fn native_page_covers_ocr(
    layer: &str,
    read: &str,
    thresholds: &OcrQualityThresholds,
    boxes: Option<&PageLineBoxes>,
) -> bool {
    let Some(boxes) = boxes else {
        return false;
    };
    if !native_layer_decodes_cleanly(layer, thresholds)
        || !ocr_confirms_layer(layer, read, thresholds)
        || !unique_literal_embedding(layer, read)
    {
        return false;
    }
    let native = literal_rows(layer);
    let read = literal_rows(read);
    rows_follow_box_inventory(&native, &boxes.layer)
        && rows_follow_box_inventory(&read, &boxes.ocr)
        && every_ocr_row_has_one_native_owner(&native, &read, boxes)
}

#[cfg(pdf_ocr)]
fn no_ocr_rich_assets(doc: &crate::types::internal::InternalDocument) -> bool {
    doc.tables.is_empty() && !doc.ocr_text_claimed_by_tables && no_ocr_rich_assets_besides_tables(doc)
}

#[cfg(pdf_ocr)]
fn no_ocr_rich_assets_besides_tables(doc: &crate::types::internal::InternalDocument) -> bool {
    doc.images.is_empty()
        && doc.diagrams.is_empty()
        && doc.uris.is_empty()
        && doc.relationships.is_empty()
        && doc.form_fields.is_empty()
        && doc.formulas.is_empty()
        && doc.recorded_formulas.is_empty()
        && doc.children.is_none()
        && doc.annotations.is_none()
        && doc.prebuilt_pages.is_none()
        && doc.supplied_content.is_none()
        && doc.revisions.is_none()
        && doc.llm_usage.is_none()
        && doc.processing_warnings.is_empty()
        && doc.ocr_page_failures.is_empty()
        && doc.uris_dropped == 0
}

/// Whether a misread OCR row may leave `element`: plain OCR text only (`PlainOcrRows`). ~keep
#[cfg(feature = "ocr-pipeline")]
fn holds_plain_ocr_rows(element: &crate::types::internal::InternalElement) -> bool {
    unannotated_ocr_text(element)
}

#[cfg(pdf_ocr)]
fn unannotated_ocr_text(element: &crate::types::internal::InternalElement) -> bool {
    use crate::types::internal::ElementKind;
    matches!(element.kind, ElementKind::Paragraph | ElementKind::OcrText { .. })
        && element.depth == 0
        && element.layer == crate::types::document_structure::ContentLayer::Body
        && element.annotations.is_empty()
        && element.anchor.is_none()
        && element.attributes.as_ref().is_none_or(|attributes| {
            attributes.is_empty() || (attributes.len() == 1 && element.measured_font_size().is_some())
        })
}

/// An element that only segments the read text into blocks: a paragraph, a heading or a list
/// item with no inline markup. Which block a line becomes is derived from the read's geometry, so
/// a page whose every word a native layer already owns takes its blocks from that layer. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn segmenting_ocr_text(element: &crate::types::internal::InternalElement) -> bool {
    use crate::types::internal::ElementKind;
    matches!(
        element.kind,
        ElementKind::Paragraph
            | ElementKind::OcrText { .. }
            | ElementKind::Heading { .. }
            | ElementKind::ListItem { .. }
    ) && element.layer == crate::types::document_structure::ContentLayer::Body
        && element.annotations.is_empty()
}

/// Whether a page's structure is only OCR text blocks and tables, whatever words they hold: no
/// image, link, formula, markup or metadata beside them.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) fn ocr_page_holds_only_text_and_tables_with(
    doc: &crate::types::internal::InternalDocument,
    is_private_metadata: impl Fn(&str, &serde_json::Value) -> bool,
) -> bool {
    use crate::types::internal::ElementKind;

    let mut metadata = doc.metadata.clone();
    metadata.additional.retain(|key, value| {
        key != crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY && !is_private_metadata(key, value)
    });
    no_ocr_rich_assets_besides_tables(doc)
        && metadata.is_empty()
        && doc.elements.iter().all(|element| {
            segmenting_ocr_text(element)
                || (matches!(element.kind, ElementKind::Table { .. })
                    && element.layer == crate::types::document_structure::ContentLayer::Body
                    && element.annotations.is_empty())
        })
}

/// Whether a page's structure holds nothing but its read text cut into blocks: the same words,
/// each once, in blocks that carry no table, image, link, formula or markup. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) fn ocr_page_only_segments_text_with(
    doc: &crate::types::internal::InternalDocument,
    read: &str,
    is_private_metadata: impl Fn(&str, &serde_json::Value) -> bool,
) -> bool {
    let mut metadata = doc.metadata.clone();
    metadata.additional.retain(|key, value| {
        key != crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY && !is_private_metadata(key, value)
    });
    // Block building normalizes quotes, escapes Markdown and splits markers, so punctuation is not
    // compared: the letters and digits of each word are. ~keep
    let solid_words = |text: &str| {
        let mut words: Vec<String> = text
            .split_whitespace()
            .map(|word| word.chars().filter(|c| c.is_alphanumeric()).collect::<String>())
            .filter(|word| !word.is_empty())
            .collect();
        words.sort_unstable();
        words
    };
    let block_words = solid_words(
        &doc.elements
            .iter()
            .map(|element| element.text.as_str())
            .collect::<Vec<_>>()
            .join(" "),
    );
    no_ocr_rich_assets(doc)
        && metadata.is_empty()
        && !doc.elements.is_empty()
        && doc.elements.iter().all(segmenting_ocr_text)
        && block_words == solid_words(read)
}

/// Whether a page's structure holds only text cut into blocks, lists and tables, with no image,
/// link, formula or markup. Its words are not compared with the read: block building rewrites
/// them, and the caller keeps a native layer it already compared with that read. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) fn ocr_page_only_structures_text_with(
    doc: &crate::types::internal::InternalDocument,
    is_private_metadata: impl Fn(&str, &serde_json::Value) -> bool,
) -> bool {
    use crate::types::internal::ElementKind;

    let mut metadata = doc.metadata.clone();
    metadata.additional.retain(|key, value| {
        key != crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY && !is_private_metadata(key, value)
    });
    let structure = |element: &crate::types::internal::InternalElement| {
        matches!(
            element.kind,
            ElementKind::Table { .. } | ElementKind::ListStart { .. } | ElementKind::ListEnd
        ) && element.layer == crate::types::document_structure::ContentLayer::Body
            && element.annotations.is_empty()
    };
    no_ocr_rich_assets_besides_tables(doc)
        && metadata.is_empty()
        && !doc.elements.is_empty()
        && doc
            .elements
            .iter()
            .all(|element| segmenting_ocr_text(element) || structure(element))
}

/// Whether a page's structure holds nothing but its read text cut into blocks and tables: the
/// same words, each once, with no image, link, formula or markup. Tables reorder the words into
/// cells and add rulings, so the words are compared by their letters and digits alone. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) fn ocr_page_only_segments_text_and_tables_with(
    doc: &crate::types::internal::InternalDocument,
    read: &str,
    is_private_metadata: impl Fn(&str, &serde_json::Value) -> bool,
) -> bool {
    ocr_page_matches_read_text_and_tables(doc, read, is_private_metadata, true)
}

/// A nonempty structure may omit any certified read words, including body text or table rows.
/// The complete clean native page carries those words; retained occurrences and rich payload
/// must still be accounted for. The caller must establish that native-page ink ownership. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) fn ocr_page_uses_only_read_text_and_tables_with(
    doc: &crate::types::internal::InternalDocument,
    read: &str,
    is_private_metadata: impl Fn(&str, &serde_json::Value) -> bool,
) -> bool {
    ocr_page_matches_read_text_and_tables(doc, read, is_private_metadata, false)
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn sorted_ocr_table_words(text: &str) -> Vec<String> {
    let mut words: Vec<String> = text
        .split_whitespace()
        .map(|word| word.chars().filter(|c| c.is_alphanumeric()).collect::<String>())
        .filter(|word| !word.is_empty())
        .collect();
    words.sort_unstable();
    words
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn ocr_page_matches_read_text_and_tables(
    doc: &crate::types::internal::InternalDocument,
    read: &str,
    is_private_metadata: impl Fn(&str, &serde_json::Value) -> bool,
    require_complete_read: bool,
) -> bool {
    use crate::types::internal::ElementKind;

    let mut metadata = doc.metadata.clone();
    metadata.additional.retain(|key, value| {
        key != crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY && !is_private_metadata(key, value)
    });
    let table_element = |element: &crate::types::internal::InternalElement| {
        matches!(element.kind, ElementKind::Table { .. })
            && element.layer == crate::types::document_structure::ContentLayer::Body
            && element.annotations.is_empty()
    };
    let table_markdowns: Vec<String> = doc.tables.iter().map(crate::table_to_markdown).collect();
    let block_text = doc
        .elements
        .iter()
        .filter(|element| !table_element(element))
        .map(|element| element.text.as_str())
        .chain(table_markdowns.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    let cells_match_markdown = doc.tables.iter().zip(&table_markdowns).all(|(table, markdown)| {
        sorted_ocr_table_words(&table.cells.iter().flatten().cloned().collect::<Vec<_>>().join(" "))
            == sorted_ocr_table_words(markdown)
    });
    let block_words = sorted_ocr_table_words(&block_text);
    let read_words = sorted_ocr_table_words(read);
    let mut remaining = read_words.iter();
    let words_match = if require_complete_read {
        block_words == read_words
    } else {
        !block_words.is_empty() && block_words.iter().all(|word| remaining.any(|source| source == word))
    };
    !doc.tables.is_empty()
        && no_ocr_rich_assets_besides_tables(doc)
        && metadata.is_empty()
        && doc
            .elements
            .iter()
            .all(|element| segmenting_ocr_text(element) || table_element(element))
        && cells_match_markdown
        && words_match
}

/// The final structure must independently retain exactly the raw OCR text. Word geometry is
/// internal here: the caller excludes explicit OCR-element/raster requests before using this. ~keep
#[cfg(pdf_ocr)]
pub(super) fn plain_ocr_page_can_yield_to_native(doc: &crate::types::internal::InternalDocument, read: &str) -> bool {
    ocr_page_has_only_plain_payload(doc) && ocr_elements_follow_text(doc, read)
}

#[cfg(pdf_ocr)]
pub(super) fn ocr_elements_follow_text(doc: &crate::types::internal::InternalDocument, read: &str) -> bool {
    doc.elements
        .iter()
        .flat_map(|element| element.text.split_whitespace())
        .eq(read.split_whitespace())
}

#[cfg(pdf_ocr)]
pub(super) fn ocr_page_has_only_plain_payload(doc: &crate::types::internal::InternalDocument) -> bool {
    ocr_page_has_only_plain_payload_with(doc, |_, _| false)
}

#[cfg(pdf_ocr)]
pub(super) fn ocr_page_has_only_plain_payload_with(
    doc: &crate::types::internal::InternalDocument,
    is_private_metadata: impl Fn(&str, &serde_json::Value) -> bool,
) -> bool {
    let mut metadata = doc.metadata.clone();
    metadata.additional.retain(|key, value| {
        key != crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY && !is_private_metadata(key, value)
    });
    no_ocr_rich_assets(doc)
        && metadata.is_empty()
        && !doc.elements.is_empty()
        && doc.elements.iter().all(unannotated_ocr_text)
}

#[cfg(pdf_ocr)]
pub(in crate::extractors::pdf) fn native_preservation_is_automatic(config: &ExtractionConfig, page: u32) -> bool {
    config
        .ocr
        .as_ref()
        .is_some_and(|ocr| ocr.element_config.is_none() && automatic_tesseract_page_settings(config, ocr, page))
}

/// Budget-recovery admission matches an explicit automatic Tesseract section and also the absent
/// section, which runs the same default Tesseract settings on an automatic scan page. The absent
/// section counts only while the automatic backend is registered, matching the automatic fallback
/// gate that selected the page for OCR. ~keep
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(in crate::extractors::pdf) fn budget_recovery_preserves_native(config: &ExtractionConfig, page: u32) -> bool {
    match config.ocr.as_ref() {
        Some(ocr) => ocr.element_config.is_none() && automatic_tesseract_page_settings(config, ocr, page),
        None => {
            crate::plugins::registry::automatic_ocr_backend_is_registered(config.plugins())
                && automatic_tesseract_page_settings(config, &OcrConfig::default(), page)
        }
    }
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) fn automatic_tesseract_page(config: &ExtractionConfig, page: u32) -> bool {
    config
        .ocr
        .as_ref()
        .is_some_and(|ocr| automatic_tesseract_page_settings(config, ocr, page))
}

#[cfg(pdf_ocr)]
fn automatic_tesseract_page_settings(config: &ExtractionConfig, ocr: &OcrConfig, page: u32) -> bool {
    #[cfg(feature = "layout-types")]
    if config.layout.is_some() {
        return false;
    }
    !config.ocr_mode.forces_all()
        && !config.requested_ocr_pages().is_some_and(|pages| pages.contains(&page))
        && !config
            .runtime
            .cancel_token
            .as_ref()
            .is_some_and(|token| token.is_cancelled())
        && !config.images.as_ref().is_some_and(|images| images.include_page_rasters)
        && ocr.enabled
        && crate::plugins::registry::uses_stock_tesseract_profile(config.plugins(), &ocr.backend)
        && ocr.pipeline.is_none()
}

/// Whether a page with lost-glyph markers is judged on its readable text when OCR may replace it.
/// Only a page the run keeps native automatically qualifies (not forced, no configured pipeline, no
/// hidden-layer probe), and only when the same page's ink corroborates its native text: the
/// markers alone prove a loss, not that what remains is right. ~keep
#[cfg(pdf_ocr)]
pub(super) fn marked_page_is_judged_on_readable_text(
    config: &ExtractionConfig,
    page: u32,
    probing_hidden_layer: bool,
    ink_corroborated: bool,
) -> bool {
    ink_corroborated && !probing_hidden_layer && native_preservation_is_automatic(config, page)
}

/// The share of a read's distinct meaningful words the native text must also spell before the
/// native layer counts as the page's visible content. It sits below the share the legitimate
/// Type0 pages of `pdf_cid_glyph_raster_2309` reach and above none, which a covered layer beside
/// a short visible line shares. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) const MIN_READ_WORD_SHARE_SPELLED_BY_NATIVE: f64 = 0.25;

/// Scripts written without spaces: a line of them is one "word" to `whole_words`, so they are
/// compared by character bigrams instead. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn is_unspaced_script(c: char) -> bool {
    matches!(u32::from(c),
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
        | 0x3040..=0x30FF
        | 0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7AF
        | 0x0E00..=0x0E7F
        | 0x1780..=0x17FF)
}

/// How many distinct bigrams of unspaced-script characters a read must share with the native text.
/// A bigram is a weaker witness than a word, so this floor sits above the word floor. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) const MIN_SHARED_UNSPACED_BIGRAMS: usize = 6;

/// How a read's distinct meaningful words meet the native layer: how many the native text also
/// spells, how many of those the read shows at a native word's own place, how many distinct words
/// the read has, and whether any shared word is alphabetic. Lost-glyph markers are removed from the
/// native text first so a word the render dropped a letter from still matches its read. Words in
/// unspaced scripts are left to `read_bigrams_in_native`. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ReadWordsInNative {
    pub(super) shared: usize,
    pub(super) placed: usize,
    pub(super) distinct: usize,
    pub(super) alphabetic: bool,
}

/// See [`ReadWordsInNative`]. `placed_words` holds the read's words that a word box shows at a
/// native word's own place; only those the native text also spells are counted. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) fn read_words_in_native(
    native: &str,
    read: &str,
    placed_words: &std::collections::HashSet<String>,
    thresholds: &OcrQualityThresholds,
) -> ReadWordsInNative {
    use super::super::unmapped_glyphs::is_lost_glyph;

    let spaced = |word: &String| !word.chars().any(is_unspaced_script);
    let spelled: std::collections::HashSet<String> =
        whole_words(&native.replace(is_lost_glyph, "")).filter(spaced).collect();
    let distinct: std::collections::HashSet<String> = whole_words(read)
        .filter(spaced)
        .filter(|word| word.chars().count() >= thresholds.min_meaningful_word_len)
        .collect();
    let shared: Vec<&String> = distinct.iter().filter(|word| spelled.contains(*word)).collect();
    ReadWordsInNative {
        shared: shared.len(),
        placed: shared.iter().filter(|word| placed_words.contains(**word)).count(),
        distinct: distinct.len(),
        alphabetic: shared.iter().any(|word| word.chars().any(char::is_alphabetic)),
    }
}

/// The distinct character bigrams of the unspaced-script runs of a text. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn unspaced_bigrams(text: &str) -> std::collections::HashSet<(char, char)> {
    let mut bigrams = std::collections::HashSet::new();
    for word in whole_words(text) {
        let mut previous: Option<char> = None;
        for c in word.chars() {
            if is_unspaced_script(c) {
                if let Some(before) = previous {
                    bigrams.insert((before, c));
                }
                previous = Some(c);
            } else {
                previous = None;
            }
        }
    }
    bigrams
}

/// The distinct unspaced-script bigrams of a read and how many the native text also holds, with
/// lost-glyph markers removed from the native text as for words. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) fn read_bigrams_in_native(native: &str, read: &str) -> (usize, usize) {
    use super::super::unmapped_glyphs::is_lost_glyph;

    let spelled = unspaced_bigrams(&native.replace(is_lost_glyph, ""));
    let distinct = unspaced_bigrams(read);
    (
        distinct.iter().filter(|bigram| spelled.contains(*bigram)).count(),
        distinct.len(),
    )
}

/// Whether the native text spells enough of the read to be the page's visible content. Spaced
/// scripts need at least the quality floor of distinct shared words (never fewer than two), one of
/// them alphabetic, so a short read cannot pass on one shared word. Then either the shared words
/// are the minimum share of the read's distinct words, or at least the floor of them are read at
/// a native word's own place: noise in the render adds words to the read and lowers the share
/// while the layer stays right, and a covered layer that spells a few visible words by chance has
/// them elsewhere on the page. Unspaced scripts (Han, kana, Hangul, Thai, Khmer) need the minimum
/// share of the read's distinct bigrams and at least `MIN_SHARED_UNSPACED_BIGRAMS` of them; they
/// have no whole words to place, so the share alone decides. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) fn native_spells_read(
    native: &str,
    read: &str,
    placed_words: &std::collections::HashSet<String>,
    thresholds: &OcrQualityThresholds,
) -> bool {
    let words = read_words_in_native(native, read, placed_words, thresholds);
    let floor = thresholds.min_meaningful_words.max(2);
    let spelled = words.distinct > 0
        && words.alphabetic
        && words.shared >= floor
        && (words.shared as f64 >= words.distinct as f64 * MIN_READ_WORD_SHARE_SPELLED_BY_NATIVE
            || words.placed >= floor);
    let (shared, distinct) = read_bigrams_in_native(native, read);
    let bigrams = shared >= MIN_SHARED_UNSPACED_BIGRAMS
        && shared as f64 >= distinct as f64 * MIN_READ_WORD_SHARE_SPELLED_BY_NATIVE;
    spelled || bigrams
}

/// What the page's geometry says about a Type0 native layer and its read: whether the layer owns
/// the read ink, whether the read covers its words, and the read's words shown at a native word's
/// own place. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) struct Type0ReadEvidence<'a> {
    pub(super) ink_owned: bool,
    pub(super) words_covered: bool,
    pub(super) placed_words: &'a std::collections::HashSet<String>,
    /// The page's noise verdict judged the read low in confidence.
    pub(super) noisy_read: bool,
}

/// A native layer that lost Type0 ink survives only when the page also shows it is visible
/// content: it owns the read ink, its words are covered by the read, or it spells the read. The
/// one rule serves both the mixed-page and the single-page retention. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) fn type0_native_is_corroborated(
    native: &str,
    read: &str,
    thresholds: &OcrQualityThresholds,
    evidence: Type0ReadEvidence<'_>,
) -> bool {
    (evidence.ink_owned
        || evidence.words_covered
        || native_spells_read(native, read, evidence.placed_words, thresholds))
        && (native_survives_type0_ink_loss(native, read, thresholds)
            || (evidence.noisy_read && native_survives_noisy_type0_read(native, read, thresholds)))
}

/// Whether a low-confidence read leaves most broken words of a clean layer unrepaired. Such a read holds the
/// layer's words only as a second, noisy copy, however large its share of them. Noise matches a few broken words
/// by chance, so half must be repaired (see [`read_repairs_word`]). A lost glyph beside a digit can be a sign or a
/// decimal point, so such a layer is left to the share rule. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) fn native_survives_noisy_type0_read(native: &str, read: &str, thresholds: &OcrQualityThresholds) -> bool {
    use super::super::unmapped_glyphs::{is_lost_glyph, strip_native_fragment};

    if lost_glyph_marks_a_number(native) {
        return false;
    }
    let mut cleaned = native.to_owned();
    strip_native_fragment(&mut cleaned);
    if !super::scoring::native_layer_is_clean(&cleaned, thresholds) {
        return false;
    }
    let letters = |token: &str| -> Vec<char> {
        token
            .trim_matches(|c: char| !c.is_alphanumeric() && !is_lost_glyph(c))
            .chars()
            .flat_map(char::to_lowercase)
            .collect()
    };
    let broken: std::collections::HashSet<Vec<char>> = native
        .split_whitespace()
        .filter(|token| token.contains(is_lost_glyph) && token.contains(char::is_alphanumeric))
        .map(letters)
        .collect();
    let read: std::collections::HashSet<Vec<char>> = read.split_whitespace().map(letters).collect();
    let repaired = broken
        .iter()
        .filter(|word| read.iter().any(|candidate| read_repairs_word(word, candidate)))
        .count();
    broken.len() >= thresholds.min_meaningful_words.max(1) && repaired * 2 < broken.len()
}

/// Whether `seen` reads the word `broken`: each lost glyph stands for one to three letters or digits, as a
/// ligature does, and every other character matches. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn read_repairs_word(broken: &[char], seen: &[char]) -> bool {
    use super::super::unmapped_glyphs::is_lost_glyph;

    const MAX_LETTERS_PER_GLYPH: usize = 3;
    // A longer token is no word, and the match costs the product of the two lengths. ~keep
    const MAX_WORD_CHARS: usize = 64;
    if broken.len() > MAX_WORD_CHARS || seen.len() < broken.len() || seen.len() > broken.len() * MAX_LETTERS_PER_GLYPH {
        return false;
    }
    // `reached[n]`: the part of `broken` matched so far can read as the first `n` characters of `seen`.
    let mut reached = vec![false; seen.len() + 1];
    reached[0] = true;
    for &glyph in broken {
        let mut next = vec![false; seen.len() + 1];
        for start in (0..seen.len()).filter(|&start| reached[start]) {
            if is_lost_glyph(glyph) {
                let letters = seen[start..].iter().take(MAX_LETTERS_PER_GLYPH);
                for (offset, _) in letters.take_while(|letter| letter.is_alphanumeric()).enumerate() {
                    next[start + offset + 1] = true;
                }
            } else if seen[start] == glyph {
                next[start + 1] = true;
            }
        }
        reached = next;
    }
    reached[seen.len()]
}

/// Whether a lost glyph of `native` touches a digit.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn lost_glyph_marks_a_number(native: &str) -> bool {
    use super::super::unmapped_glyphs::is_lost_glyph;

    native
        .chars()
        .zip(native.chars().skip(1))
        .any(|(a, b)| (is_lost_glyph(a) && b.is_numeric()) || (a.is_numeric() && is_lost_glyph(b)))
}

/// Compare recoverable native word occurrences only after the same page render lost Type0 ink. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) fn native_survives_type0_ink_loss(native: &str, read: &str, thresholds: &OcrQualityThresholds) -> bool {
    use super::super::unmapped_glyphs::{is_lost_glyph, strip_native_fragment};

    if !native.contains(is_lost_glyph) {
        return false;
    }
    let mut cleaned = native.to_owned();
    strip_native_fragment(&mut cleaned);
    if !super::scoring::native_layer_is_clean(&cleaned, thresholds) {
        return false;
    }

    let meaningful = |word: &String| word.chars().count() >= thresholds.min_meaningful_word_len;
    let mut available = ahash::AHashMap::<String, usize>::new();
    for word in whole_words(read).filter(meaningful) {
        *available.entry(word).or_default() += 1;
    }
    let mut retained = 0usize;
    let mut total = 0usize;
    for word in whole_words(&cleaned).filter(meaningful) {
        total += 1;
        if let Some(count) = available.get_mut(&word).filter(|count| **count > 0) {
            *count -= 1;
            retained += 1;
        }
    }
    total >= thresholds.min_meaningful_words.max(1)
        && ((retained as f64) < total as f64 * MIN_LAYER_WORD_SHARE_READ_BY_OCR
            || read_brings_nothing_to_broken_words(native, &cleaned, read))
}

/// Whether a lost glyph broke a word of `native` and the read brings nothing the layer lacks: each word and number
/// of the read, counted with repeats, is one of the layer or two adjacent ones run together, and it holds no math or
/// currency sign more often than the layer. A lost glyph beside a digit can be a sign or a decimal point, so it
/// always fails this. A render that keeps the width of the lost glyph lets OCR read the same broken words, so a high
/// share of native words does not show that OCR saw the glyph. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn read_brings_nothing_to_broken_words(native: &str, cleaned: &str, read: &str) -> bool {
    use super::super::unmapped_glyphs::is_lost_glyph;

    let marks_a_word = native
        .split_whitespace()
        .any(|token| token.contains(is_lost_glyph) && token.contains(char::is_alphanumeric));
    if lost_glyph_marks_a_number(native) || !marks_a_word {
        return false;
    }
    const SIGNS: &str = "$%+-<=>\u{a2}\u{a3}\u{a4}\u{a5}\u{ac}\u{b0}\u{b1}\u{d7}\u{f7}";
    let is_sign = |c: &char| SIGNS.contains(*c) || matches!(c, '\u{20a0}'..='\u{20cf}' | '\u{2190}'..='\u{22ff}');
    let words: Vec<String> = whole_words(cleaned).collect();
    let mut held = ahash::AHashMap::<String, usize>::new();
    for joined in words.windows(2).map(|pair| pair.concat()) {
        *held.entry(joined).or_default() += 1;
    }
    let signs = cleaned.chars().filter(is_sign).map(String::from);
    for word in words.into_iter().chain(signs) {
        *held.entry(word).or_default() += 1;
    }
    whole_words(read)
        .chain(read.chars().filter(is_sign).map(String::from))
        .all(|word| {
            held.get_mut(&word)
                .filter(|count| **count > 0)
                .map(|count| *count -= 1)
                .is_some()
        })
}

/// Native source rows restored before OCR when complete native-page preservation is unproved. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(crate) struct LayerFirst {
    /// Native source rows whose complete literal coverage is unproved, one per line. ~keep
    pub(crate) lines: String,
    /// The lost-glyph markers stripped from `lines`: the glyphs the restored rows lack. ~keep
    pub(crate) lost_glyphs: usize,
    /// The whole native layer text of the page: the rows put first and the rows the OCR text holds. ~keep
    pub(crate) source_layer: String,
    /// The OCR rows that misread a row of `lines`: each leaves the OCR text and the structured
    /// page of its own page once, so the row is printed once, as the native read it. ~keep
    pub(crate) misread_ocr_rows: Vec<MisreadOcrRow>,
    /// Whether the band rule of a margin-only page paired `misread_ocr_rows`: only such a row can
    /// leave the OCR text where the structured page holds no line of it. ~keep
    pub(crate) band_rule: bool,
}
/// Literal source identity normalizes case, whitespace and the Markdown cell delimiter (`|`, and
/// `\|` for a cell that holds one), so that a table row of the OCR text keys like the plain native
/// row it reads; every other delimiter stays. Fuzzy page confirmation uses `whole_words`
/// separately. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(super) fn line_key(line: &str) -> String {
    line.replace("\\|", " ")
        .split(|c: char| c.is_whitespace() || c == '|')
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}
/// How a leading token was recognized as a list marker. ~keep
#[cfg(feature = "ocr-pipeline")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LeadingMarkerKind {
    /// A bullet glyph, which OCR may omit or misread.
    Glyph,
    /// A repeated lowercase letter that stands for a symbol-font bullet, which must keep an OCR
    /// leading token so an omitted real letter stays content. ~keep
    RepeatedLetter,
}
/// Whether a single character is a bullet glyph a source row may open with. A value sign or a
/// currency sign before a number is content, not a list marker. ~keep
#[cfg(feature = "ocr-pipeline")]
fn is_bullet_marker_char(ch: char) -> bool {
    matches!(
        ch,
        '•' | '·'
            | '◦'
            | '▪'
            | '▫'
            | '‣'
            | '⁃'
            | '∙'
            | '●'
            | '○'
            | '■'
            | '□'
            | '►'
            | '▶'
            | '▸'
            | '▹'
            | '➤'
            | '➢'
            | '❖'
            | '◆'
            | '◇'
            | '-'
            | '–'
            | '—'
            | '*'
    )
}
/// The first character of the row before line-key case folding strips its case. ~keep
#[cfg(feature = "ocr-pipeline")]
fn raw_leading_char(row: &str) -> Option<char> {
    row.replace("\\|", " ")
        .split(|c: char| c.is_whitespace() || c == '|')
        .find(|word| !word.is_empty())
        .and_then(|word| word.chars().next())
}
/// Whether a dash-like leading token is followed by a number, which makes the dash a minus sign
/// rather than a list bullet. ~keep
#[cfg(feature = "ocr-pipeline")]
fn dash_precedes_number(ch: char, rest: &str) -> bool {
    matches!(ch, '-' | '–' | '—')
        && rest
            .chars()
            .next()
            .is_some_and(|next| next.is_numeric() || matches!(next, '+' | '-' | '$' | '€' | '£' | '¥'))
}
/// Leading tokens that open source rows as list markers: a lone bullet glyph, or a lowercase
/// single character repeated before consecutive rows whose text opens capitalized (a bullet glyph
/// mapped to a letter, such as `r` in a symbol font). A repeated ordinary word, an uppercase
/// letter and a minus sign before a number are no marker. ~keep
#[cfg(feature = "ocr-pipeline")]
fn list_marker_tokens(rows: &[&str]) -> ahash::AHashMap<String, LeadingMarkerKind> {
    const MIN_REPEATED_MARKER_ROWS: usize = 3;
    let mut markers = ahash::AHashMap::new();
    let mut repeated: Option<(String, usize)> = None;
    for row in rows {
        let key = line_key(row);
        let Some((leading, rest)) = key.split_once(' ') else {
            repeated = None;
            continue;
        };
        let single = leading.chars().next().filter(|_| leading.chars().count() == 1);
        let Some(ch) = single else {
            repeated = None;
            continue;
        };
        if is_bullet_marker_char(ch) && !dash_precedes_number(ch, rest) {
            markers.insert(leading.to_string(), LeadingMarkerKind::Glyph);
            repeated = None;
        } else if ch.is_ascii_lowercase()
            && raw_leading_char(row).is_some_and(|raw| raw.is_ascii_lowercase())
            && rest_opens_capitalized(row)
        {
            match &mut repeated {
                Some((previous, count)) if previous == leading => {
                    *count += 1;
                    if *count >= MIN_REPEATED_MARKER_ROWS {
                        markers.insert(leading.to_string(), LeadingMarkerKind::RepeatedLetter);
                    }
                }
                _ => repeated = Some((leading.to_string(), 1)),
            }
        } else {
            repeated = None;
        }
    }
    markers
}
/// Whether the row's text after its leading token opens with a capital letter. ~keep
#[cfg(feature = "ocr-pipeline")]
fn rest_opens_capitalized(row: &str) -> bool {
    row.split_whitespace()
        .nth(1)
        .and_then(|word| word.chars().next())
        .is_some_and(char::is_uppercase)
}
/// Whether the OCR row holds the source row after a list marker as one whole row, allowing only an
/// optional leading OCR token in place of the marker. A repeated lowercase letter keeps a leading
/// OCR token when it is a marker; when OCR omits that letter, the native row is content. ~keep
#[cfg(feature = "ocr-pipeline")]
fn list_marker_covers(source: &str, read: &str, markers: &ahash::AHashMap<String, LeadingMarkerKind>) -> bool {
    let Some((leading, rest)) = source.split_once(' ') else {
        return false;
    };
    let Some(kind) = markers.get(leading).copied() else {
        return false;
    };
    let words: Vec<&str> = rest.split_whitespace().collect();
    let read: Vec<&str> = read.split_whitespace().collect();
    if words.is_empty() {
        return false;
    }
    match kind {
        LeadingMarkerKind::Glyph => read == words || (read.len() == words.len() + 1 && read[1..] == words),
        LeadingMarkerKind::RepeatedLetter => read.len() == words.len() + 1 && read[1..] == words,
    }
}
/// The box of one line on its page. Both sides of a merge give their boxes in one coordinate
/// space, with `top` below `bottom` on the axis of reading order; the unit does not matter. ~keep
#[cfg(feature = "ocr-pipeline")]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LineBox {
    pub(crate) left: f32,
    pub(crate) top: f32,
    pub(crate) right: f32,
    pub(crate) bottom: f32,
}
/// The share of the shorter height and of the shorter width that two line boxes must share before
/// one owns the place of the other. Half: a line box is at most half off its own line. ~keep
#[cfg(feature = "ocr-pipeline")]
const MIN_OWNED_OVERLAP_SHARE: f32 = 0.5;
#[cfg(feature = "ocr-pipeline")]
impl LineBox {
    /// Whether this box owns the place of `other`: the two share a line band (at least half of the
    /// shorter height) and a horizontal run (at least half of the shorter width). ~keep
    pub(crate) fn owns(&self, other: &LineBox) -> bool {
        if ![
            self.left,
            self.top,
            self.right,
            self.bottom,
            other.left,
            other.top,
            other.right,
            other.bottom,
        ]
        .iter()
        .all(|coordinate| coordinate.is_finite())
        {
            return false;
        }
        let shared_height = (self.bottom.min(other.bottom) - self.top.max(other.top)).max(0.0);
        let shared_width = (self.right.min(other.right) - self.left.max(other.left)).max(0.0);
        let shorter_height = (self.bottom - self.top).min(other.bottom - other.top);
        let shorter_width = (self.right - self.left).min(other.right - other.left);
        shorter_height > 0.0
            && shorter_width > 0.0
            && shared_height >= MIN_OWNED_OVERLAP_SHARE * shorter_height
            && shared_width >= MIN_OWNED_OVERLAP_SHARE * shorter_width
    }
}
/// One line of a page with its box and literal source identity. ~keep
#[cfg(feature = "ocr-pipeline")]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LineAt {
    /// Whitespace- and case-normalized literal row (see `line_key`). ~keep
    pub(crate) key: String,
    pub(crate) bbox: LineBox,
}
#[cfg(feature = "ocr-pipeline")]
impl LineAt {
    pub(crate) fn new(line: &str, bbox: LineBox) -> Self {
        Self {
            key: line_key(line),
            bbox,
        }
    }
}
/// The native and OCR row inventories in the same PDF-point coordinate space. ~keep
#[cfg(feature = "ocr-pipeline")]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PageLineBoxes {
    pub(crate) layer: Vec<LineAt>,
    pub(crate) ocr: Vec<LineAt>,
}
/// The box of a run of segments on one line: the segments' extent in PDF points. `top` is the
/// lower coordinate on the vertical axis: both sides of a merge give their boxes in the same
/// bottom-left frame, so the overlap test does not depend on which way the axis runs. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(super) fn segments_line_at(segments: &[crate::pdf::hierarchy::SegmentData], strip_markers: bool) -> Option<LineAt> {
    let mut bbox: Option<LineBox> = None;
    for segment in segments {
        let next = LineBox {
            left: segment.x,
            top: segment.y,
            right: segment.x + segment.width,
            bottom: segment.y + segment.height,
        };
        bbox = Some(match bbox {
            None => next,
            Some(b) => LineBox {
                left: b.left.min(next.left),
                top: b.top.min(next.top),
                right: b.right.max(next.right),
                bottom: b.bottom.max(next.bottom),
            },
        });
    }
    let text = segments
        .iter()
        .map(|segment| segment.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    // A native box is keyed on its readable text, so a row whose segments break at a marker
    // still finds its box. ~keep
    let text = if strip_markers {
        super::super::unmapped_glyphs::readable_text(&text).into_owned()
    } else {
        text
    };
    let line = LineAt::new(&text, bbox?);
    (!line.key.is_empty()).then_some(line)
}
/// The share of a segment's height within which the next segment's baseline is on the same
/// line. ~keep
#[cfg(feature = "ocr-pipeline")]
const SAME_LINE_BASELINE_SHARE: f32 = 0.5;

#[cfg(feature = "ocr-pipeline")]
pub(super) fn native_line_runs(
    segments: &[crate::pdf::hierarchy::SegmentData],
) -> impl Iterator<Item = &[crate::pdf::hierarchy::SegmentData]> {
    segments.chunk_by(|previous, next| {
        (previous.baseline_y - next.baseline_y).abs() <= SAME_LINE_BASELINE_SHARE * previous.height.max(1.0)
    })
}
/// The line boxes of a page's merge: one per native line, from the segments of the text layer
/// grouped by baseline in their order, and one per OCR paragraph line. The native side comes in
/// PDF points. The OCR side comes in the frame its route left it in: `ocr_scale` is the factor
/// per axis that takes it to points, `(1.0, 1.0)` when the route rescaled the paragraphs
/// already. Missing either inventory leaves native row coverage uncertified. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(crate) fn page_line_boxes(
    native: &[crate::pdf::hierarchy::SegmentData],
    ocr: &[crate::pdf::structure::types::PdfParagraph],
    ocr_scale: (f32, f32),
) -> Option<PageLineBoxes> {
    let boxes = known_line_boxes(native, ocr, ocr_scale);
    (!boxes.layer.is_empty() && !boxes.ocr.is_empty()).then_some(boxes)
}
/// The line boxes as for [`page_line_boxes`], when either side can be empty. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) fn known_line_boxes(
    native: &[crate::pdf::hierarchy::SegmentData],
    ocr: &[crate::pdf::structure::types::PdfParagraph],
    ocr_scale: (f32, f32),
) -> PageLineBoxes {
    let layer = native_line_runs(native)
        .filter_map(|line| segments_line_at(line, true))
        .collect();
    let (scale_x, scale_y) = ocr_scale;
    let ocr: Vec<LineAt> = ocr
        .iter()
        .flat_map(|paragraph| paragraph.lines.iter())
        .filter_map(|line| segments_line_at(&line.segments, false))
        .map(|line| LineAt {
            bbox: LineBox {
                left: line.bbox.left * scale_x,
                top: line.bbox.top * scale_y,
                right: line.bbox.right * scale_x,
                bottom: line.bbox.bottom * scale_y,
            },
            ..line
        })
        .collect();
    PageLineBoxes { layer, ocr }
}
/// The readable text layers of a run by one-indexed page, and the line boxes of the pages that
/// have them. A page in `lines` and not in `boxes` gets its layer first and loses no OCR line. A page in
/// `band_kept` is a margin-only page whose native band lines stay: it takes the band rule. ~keep
#[cfg(feature = "ocr-pipeline")]
#[derive(Clone, Copy, Debug)]
pub(crate) struct PageLayers<'a> {
    pub(crate) lines: &'a ahash::AHashMap<u32, String>,
    pub(crate) boxes: &'a ahash::AHashMap<u32, PageLineBoxes>,
    pub(crate) band_kept: &'a [u32],
}
// OCR lines this thread's `OcrRowIndex::band` windows held, so a test can bound the matching work without
// timing it. ~keep
#[cfg(all(test, feature = "ocr-pipeline"))]
thread_local! {
    pub(crate) static OCR_BAND_LINES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
/// The OCR lines of a page ordered by the vertical centre of their box: the row index that bounds
/// the matching work to one band per layer line. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(crate) struct OcrRowIndex {
    /// `(centre, index into the page's OCR lines)`, ascending by centre. ~keep
    rows: Vec<(f32, usize)>,
}
#[cfg(feature = "ocr-pipeline")]
impl OcrRowIndex {
    pub(crate) fn new(ocr: &[LineAt]) -> Self {
        let mut rows: Vec<(f32, usize)> = ocr
            .iter()
            .enumerate()
            .map(|(at, line)| ((line.bbox.top + line.bbox.bottom) / 2.0, at))
            .collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        Self { rows }
    }
    /// The band of a layer line's box: the indices of the OCR lines whose centre lies within one
    /// height of the box. A line box taller than twice the layer line can own nothing. ~keep
    pub(crate) fn band(&self, bbox: &LineBox) -> impl Iterator<Item = usize> + '_ {
        let height = bbox.bottom - bbox.top;
        let from = self.rows.partition_point(|(centre, _)| *centre < bbox.top - height);
        let to = self.rows.partition_point(|(centre, _)| *centre <= bbox.bottom + height);
        let window = &self.rows[from..to.max(from)];
        #[cfg(test)]
        OCR_BAND_LINES.set(OCR_BAND_LINES.get() + window.len());
        window.iter().map(|(_, at)| *at)
    }
}
/// Geometry establishes the row; ordered literal tokens establish complete native coverage. ~keep
#[cfg(feature = "ocr-pipeline")]
fn owned_row_covers_source(source: &str, read: &str) -> bool {
    if let Some(pattern) = marked_row_pattern(source, false) {
        return pattern.is_match(read);
    }
    let source: Vec<_> = source.split_whitespace().collect();
    let read: Vec<_> = read.split_whitespace().collect();
    !source.is_empty() && read.windows(source.len()).any(|window| window == source)
}

/// The layer lines that the OCR text lacks, and the OCR lines whose place those lines own, with
/// boxes on both sides. A layer line is read line-wise: it spends its first unused box with its
/// key, and takes a unique unused OCR line of its band whose place that box owns and that is
/// not an exact read of another layer line. The line is missing when the owned OCR line lacks
/// ordered literal coverage. An owned OCR row with complete native coverage needs no
/// restoration. A line that the geometry cannot place (no native box with its text, or no single
/// owned OCR line) is missing unless one OCR line holds it whole in words that no other layer
/// line took. A line-wise test keeps the words of a layer line spread over several OCR lines
/// from masking the layer line. A missing line takes with it the OCR line that misreads it: its
/// owned line, or for an unplaced line the unused OCR line that misreads it best of the few
/// nearest to it in length (`MisreadCandidates::take_best`); every other OCR line remains.
/// `row_lines` holds the line of each OCR row in the page's OCR text (`boxed_row_lines`). ~keep
#[cfg(feature = "ocr-pipeline")]
fn layer_lines_missing_and_owned<'a>(
    layer: &'a str,
    boxes: &PageLineBoxes,
    row_lines: &[Option<usize>],
) -> RowsToRestore<'a> {
    let layer_keys: std::collections::HashSet<String> = layer.lines().map(line_key).collect();
    let index = OcrRowIndex::new(&boxes.ocr);
    let candidates = MisreadCandidates::new(boxes.ocr.iter().map(|line| line.key.as_str()));
    let misread_at = |at: usize, native_key: String| MisreadOcrRow {
        page: None,
        line: row_lines.get(at).copied().flatten(),
        bbox: Some(boxes.ocr[at].bbox),
        key: boxes.ocr[at].key.clone(),
        native_key,
    };
    let layer_rows: Vec<&str> = layer_source_rows(layer).collect();
    let markers = list_marker_tokens(&layer_rows);
    let mut layer_boxes: ahash::AHashMap<&str, std::collections::VecDeque<usize>> = ahash::AHashMap::new();
    for (at, line) in boxes.layer.iter().enumerate() {
        layer_boxes.entry(line.key.as_str()).or_default().push_back(at);
    }
    let mut ocr_used = vec![false; boxes.ocr.len()];
    let mut read = OcrRowSpans::new(&boxes.ocr);
    let mut missing = Vec::new();
    let mut misread = Vec::new();
    let mut unplaced = Vec::new();
    for (row, line) in layer_rows.iter().copied().enumerate() {
        let key = line_key(line);
        // The native boxes are keyed on their readable text (see `segments_line_at`). ~keep
        let box_key = line_key(&super::super::unmapped_glyphs::readable_text(line));
        let owner = layer_boxes
            .get_mut(box_key.as_str())
            .and_then(std::collections::VecDeque::pop_front)
            .map(|at| boxes.layer[at].bbox);
        let owned = owner.and_then(|owner| {
            let mut candidates = index.band(&owner).filter(|at| {
                let ocr = &boxes.ocr[*at];
                !ocr_used[*at] && (ocr.key == key || !layer_keys.contains(&ocr.key)) && owner.owns(&ocr.bbox)
            });
            let first = candidates.next()?;
            candidates.next().is_none().then_some(first)
        });
        match owned {
            Some(at) => {
                ocr_used[at] = true;
                let covers = owned_row_covers_source(&key, &boxes.ocr[at].key);
                let marker_covers = list_marker_covers(&key, &boxes.ocr[at].key, &markers);
                if covers || marker_covers {
                    let spend = if covers {
                        key.as_str()
                    } else {
                        key.split_once(' ').map_or(key.as_str(), |(_, rest)| rest)
                    };
                    read.spend(at, spend);
                } else {
                    missing.push((row, line));
                    if candidates.misreads(&NativeRow::new(&key, false), at) {
                        misread.push(misread_at(at, key));
                    }
                }
            }
            None => unplaced.push((row, line)),
        }
    }
    // A row the geometry cannot place (no native box with its text, or no single OCR row that
    // its box owns) comes from OCR when one OCR row holds it whole, in words no other row took.
    // Rows without markers take their words first, so a marked row never takes the read of an
    // equal one. ~keep
    let (marked, unmarked): (Vec<_>, Vec<_>) = unplaced.into_iter().partition(|(_, line)| {
        let key = line_key(line);
        line.contains(super::super::unmapped_glyphs::is_lost_glyph)
            || key
                .split_once(' ')
                .is_some_and(|(leading, _)| markers.contains_key(leading))
    });
    let mut pool = candidates.pool(&ocr_used);
    for (row, line) in unmarked.into_iter().chain(marked) {
        let key = line_key(line);
        if let Some(at) = read.take_whole(&key) {
            candidates.release(&mut pool, at);
            continue;
        }
        let marker_at = key.split_once(' ').and_then(|(leading, rest)| {
            let kind = *markers.get(leading)?;
            let words: Vec<&str> = rest.split_whitespace().collect();
            read.take_marker_row(&words, kind)
        });
        if let Some(at) = marker_at {
            candidates.release(&mut pool, at);
            continue;
        }
        missing.push((row, line));
        if let Some(at) = candidates.take_best(&mut pool, &NativeRow::new(&key, false), row) {
            read.take_row(at);
            misread.push(misread_at(at, key));
        }
    }
    missing.sort_unstable_by_key(|(row, _)| *row);
    RowsToRestore {
        rows: missing.into_iter().map(|(_, line)| line).collect(),
        misread,
    }
}
/// The words of each OCR row of a page, and which of them a layer row has taken. ~keep
#[cfg(feature = "ocr-pipeline")]
struct OcrRowSpans<'a> {
    rows: Vec<Vec<&'a str>>,
    taken: Vec<Vec<bool>>,
}
#[cfg(feature = "ocr-pipeline")]
impl<'a> OcrRowSpans<'a> {
    fn new(ocr: &'a [LineAt]) -> Self {
        let rows: Vec<Vec<&str>> = ocr.iter().map(|line| line.key.split_whitespace().collect()).collect();
        let taken = rows.iter().map(|row| vec![false; row.len()]).collect();
        Self { rows, taken }
    }
    /// Take a whole unused OCR row that holds `words` after a marker: a glyph marker may be omitted
    /// by OCR, while a repeated-letter marker needs its own leading OCR token. ~keep
    fn take_marker_row(&mut self, words: &[&str], kind: LeadingMarkerKind) -> Option<usize> {
        if words.is_empty() {
            return None;
        }
        let at = (0..self.rows.len()).find(|&at| {
            if !self.taken[at].iter().all(|taken| !taken) {
                return false;
            }
            let row: &[&str] = &self.rows[at];
            match kind {
                LeadingMarkerKind::Glyph => row == words || (row.len() == words.len() + 1 && row[1..] == *words),
                LeadingMarkerKind::RepeatedLetter => row.len() == words.len() + 1 && row[1..] == *words,
            }
        })?;
        self.taken[at].fill(true);
        Some(at)
    }
    /// Mark every word span of OCR row `at` taken, so no other row claims its content. ~keep
    fn take_row(&mut self, at: usize) {
        if let Some(taken) = self.taken.get_mut(at) {
            taken.fill(true);
        }
    }
    /// The first untaken run of the words of `key` in OCR row `at`, marked taken. A row with
    /// lost-glyph markers takes the untaken words its pattern matches. ~keep
    fn spend(&mut self, at: usize, key: &str) -> bool {
        if let Some(pattern) = marked_row_pattern(key, false) {
            return self.take_marked(at, &pattern);
        }
        let words: Vec<&str> = key.split_whitespace().collect();
        self.take_words(at, &words)
    }
    /// The first untaken run of `words` in OCR row `at`, marked taken. ~keep
    fn take_words(&mut self, at: usize, words: &[&str]) -> bool {
        let (Some(row), Some(taken)) = (self.rows.get(at), self.taken.get_mut(at)) else {
            return false;
        };
        if words.is_empty() || words.len() > row.len() {
            return false;
        }
        let Some(start) = (0..=row.len() - words.len()).find(|start| {
            row[*start..*start + words.len()] == *words && !taken[*start..*start + words.len()].contains(&true)
        }) else {
            return false;
        };
        taken[start..start + words.len()].fill(true);
        true
    }
    /// The first match of a marked row pattern in OCR row `at` whose words are all untaken,
    /// marked taken: a marked row consumes its match as an equal row does. ~keep
    fn take_marked(&mut self, at: usize, pattern: &regex::Regex) -> bool {
        let (Some(row), Some(taken)) = (self.rows.get(at), self.taken.get_mut(at)) else {
            return false;
        };
        let joined = row.join(" ");
        for found in pattern.find_iter(&joined) {
            let text = found.as_str();
            let span = text.trim_matches(' ');
            if span.is_empty() {
                continue;
            }
            let start = found.start() + (text.len() - text.trim_start_matches(' ').len());
            let first = joined[..start].matches(' ').count();
            let count = span.split(' ').count();
            if first + count <= taken.len() && !taken[first..first + count].contains(&true) {
                taken[first..first + count].fill(true);
                return true;
            }
        }
        false
    }
    /// Whether one OCR row holds `key` whole in untaken words, read marker-aware. The pattern of a
    /// marked key and the words of a plain key are read once for all rows. ~keep
    fn take_whole(&mut self, key: &str) -> Option<usize> {
        if let Some(pattern) = marked_row_pattern(key, false) {
            return (0..self.rows.len()).find(|&at| self.take_marked(at, &pattern));
        }
        let words: Vec<&str> = key.split_whitespace().collect();
        (0..self.rows.len()).find(|&at| self.take_words(at, &words))
    }
}
/// Restore unproved native rows after the OCR stage has been chosen. Without geometry, only
/// complete equal OCR row occurrences certify coverage. With geometry, complete ordered
/// native-token coverage is sufficient, and a row the geometry leaves uncovered is then held
/// against the OCR text as without geometry: a row OCR read into a table (its cells have no line
/// box) is covered. Ambiguous and differing OCR payloads remain beside restored native rows,
/// except the one OCR row that misreads a restored row and that plain OCR text holds
/// (`MisreadCandidates`, `PlainOcrRows`): that row is not printed, and it leaves only the page
/// of `plain_rows`. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(crate) fn layer_lines_to_put_first(
    layer: &str,
    ocr_text: &str,
    noise_verdict: bool,
    thresholds: &OcrQualityThresholds,
    boxes: Option<&PageLineBoxes>,
    plain_rows: PlainOcrRows,
) -> Option<LayerFirst> {
    if !noise_verdict && !ocr_confirms_layer(layer, ocr_text, thresholds) {
        return None;
    }
    let restore = match boxes {
        Some(boxes) if !noise_verdict => {
            let geometry = layer_lines_missing_and_owned(layer, boxes, &boxed_row_lines(ocr_text, boxes));
            rows_the_ocr_text_lacks_too(layer, geometry, ocr_text, boxes)?
        }
        _ => layer_lines_absent_from_ocr(layer, ocr_text)?,
    };
    layer_first_of(layer, restore, plain_rows)
}
/// The text of each page in `pages`, trimmed: the native band lines of a margin-only page that goes to
/// OCR. A page with no text is absent. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(crate) fn band_layers(
    native_text: &str,
    boundaries: &[crate::types::PageBoundary],
    pages: &[u32],
) -> ahash::AHashMap<u32, String> {
    boundaries
        .iter()
        .filter(|boundary| pages.contains(&boundary.page_number))
        .filter_map(|boundary| {
            let text = native_text.get(boundary.byte_start..boundary.byte_end)?.trim();
            (!text.is_empty()).then(|| (boundary.page_number, text.to_string()))
        })
        .collect()
}
/// The text an OCR row reads as Markdown, keyed as `line_key` keys it: paired emphasis, a heading marker
/// and backslash escapes leave it, and an entity reads as its character (`&amp;` as `&`). A row with
/// any other Markdown construct keeps every character. ~keep
#[cfg(feature = "ocr-pipeline")]
fn markdown_text_key(key: &str) -> String {
    use pulldown_cmark::{Event, Parser, Tag, TagEnd};
    let mut text = String::new();
    for event in Parser::new(key) {
        match event {
            Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::Emphasis | Tag::Strong)
            | Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Emphasis | TagEnd::Strong) => {}
            Event::Text(part) => text.push_str(&part),
            _ => return key.to_string(),
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
/// `native` without the delimiters of its paired Markdown emphasis whose span no letter or digit
/// touches from outside, so `**2025**` reads as `2025` and the `*` of `5*3*2` stays. ~keep
#[cfg(feature = "ocr-pipeline")]
fn without_paired_emphasis(native: &str) -> String {
    use pulldown_cmark::{Event, Parser, Tag};
    let mut dropped = vec![false; native.len()];
    let alphanumeric_at = |at: Option<char>| at.is_some_and(char::is_alphanumeric);
    for (event, span) in Parser::new(native).into_offset_iter() {
        let width = match event {
            Event::Start(Tag::Strong) => 2,
            Event::Start(Tag::Emphasis) => 1,
            _ => continue,
        };
        let delimiter = |at: usize| native.as_bytes().get(at).is_some_and(|b| matches!(b, b'*' | b'_'));
        let touched = alphanumeric_at(native[..span.start].chars().next_back())
            || alphanumeric_at(native[span.end..].chars().next());
        let ends = (span.start..span.start + width).chain(span.end.saturating_sub(width)..span.end);
        if !touched && span.end >= span.start + 2 * width && ends.clone().all(delimiter) {
            ends.for_each(|at| dropped[at] = true);
        }
    }
    native
        .char_indices()
        .filter(|&(at, _)| !dropped[at])
        .map(|(_, c)| c)
        .collect()
}
/// Whether `c` is a sign that opens a number. ~keep
#[cfg(feature = "ocr-pipeline")]
fn is_sign(c: char) -> bool {
    matches!(c, '-' | '+' | '\u{2212}' | '\u{2013}')
}
/// Whether the rest of a row opens with a number, after any currency prefix. A decimal separator that
/// a digit follows opens a number too, as in `.5`. ~keep
#[cfg(feature = "ocr-pipeline")]
fn number_follows(rest: &std::iter::Peekable<std::str::Chars<'_>>) -> bool {
    const CURRENCY: &[char] = &['$', '€', '£', '¥', '₹', '₩', '₽', '₺', '₪', '₫', '₦', '₱', '฿'];
    let mut after = rest.clone().skip_while(|c| CURRENCY.contains(c));
    match after.next() {
        Some('.' | ',') => after.next().is_some_and(|c| c.is_numeric()),
        Some(c) => c.is_numeric(),
        None => false,
    }
}
/// Whether `read` is `native` with only characters that are no letter or digit left out, and none
/// of them before a digit once paired emphasis is formatting: a mark inside or before a number is
/// content, so `Rev 12` is no read of `Rev 1.2` and `500` is no read of `-500`, while `2025` reads
/// `__2025__`. ~keep
#[cfg(feature = "ocr-pipeline")]
fn lacks_only_marks(read: &str, native: &str) -> bool {
    let letters = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let read_letters = letters(read);
    if read_letters.is_empty() || read_letters != letters(native) {
        return false;
    }
    let native = without_paired_emphasis(native);
    let mut rest = native.chars().peekable();
    read.chars().all(|c| {
        while let Some(n) = rest.next() {
            if n == c {
                return true;
            }
            if rest.peek().is_some_and(|next| next.is_numeric()) || (is_sign(n) && number_follows(&rest)) {
                return false;
            }
        }
        false
    })
}
/// Whether the letters and digits of `read` hold those of `native` as one unbroken run. This picks the native
/// row of a redrawn OCR row and does not judge the other letters of the read: `redrawn_row_keys` has proved
/// that each of them lies on a mark of the layer. ~keep
#[cfg(feature = "ocr-pipeline")]
fn holds_native_run(read: &str, native: &str) -> bool {
    let fold = |text: &str| -> String {
        text.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    let native_run = fold(native);
    !native_run.is_empty() && fold(read).contains(&native_run)
}
/// The native rows of a margin-only page that the OCR text lacks, with no check that the OCR text
/// confirms the layer. A plain OCR row paired with a native row other than by equality leaves, and
/// the native row prints. A block of its own keeps its row; it holds the native row only when it reads
/// every character of it as Markdown text. `redrawn` holds the keys of the OCR rows of the page that read
/// only glyph ink of the layer over a flat ground (see `RowPairing::Redrawn`). ~keep
#[cfg(feature = "ocr-pipeline")]
#[cfg(test)]
pub(crate) fn band_lines_to_put_first(
    layer: &str,
    ocr_text: &str,
    plain_rows: PlainOcrRows,
    redrawn: &ahash::AHashSet<String>,
) -> Option<LayerFirst> {
    band_lines_to_put_first_with_boxes(layer, ocr_text, plain_rows, redrawn, None)
}
#[cfg(feature = "ocr-pipeline")]
pub(crate) fn band_lines_to_put_first_with_boxes(
    layer: &str,
    ocr_text: &str,
    mut plain_rows: PlainOcrRows,
    redrawn: &ahash::AHashSet<String>,
    boxes: Option<&PageLineBoxes>,
) -> Option<LayerFirst> {
    let band = BandPage {
        structured: plain_rows.rows.is_some(),
        redrawn,
    };
    let mut paired = pair_layer_rows(layer, ocr_text, Some(band));
    if let Some(boxes) = boxes.filter(|_| may_have_confusable_band_identifier(layer, ocr_text)) {
        pair_confusable_band_rows(&mut paired, ocr_text, boxes);
    }
    let mut restore = RowsToRestore::default();
    for (row, pair) in paired.rows.iter().zip(&paired.pairs) {
        let Some((at, pairing)) = *pair else {
            restore.rows.push(*row);
            continue;
        };
        if matches!(pairing, RowPairing::Equal | RowPairing::Table) {
            continue;
        }
        if plain_rows.take(&paired.ocr[at]) {
            restore.misread.push(paired.misread_row(at, row));
        } else if pairing == RowPairing::Formatted {
            continue;
        }
        restore.rows.push(*row);
    }
    if restore.rows.is_empty() {
        return None;
    }
    // Each misread row took its plain row above: every row that remains is plain. ~keep
    layer_first_of(
        layer,
        restore,
        PlainOcrRows {
            page: plain_rows.page,
            rows: None,
        },
    )
    .map(|first| LayerFirst {
        band_rule: true,
        ..first
    })
}
/// Avoid computing fresh line geometry for band pages with no candidate ambiguity. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(super) fn may_have_confusable_band_identifier(layer: &str, read: &str) -> bool {
    (layer.contains("-B") || layer.contains("-b")) && read.contains("-8")
}

/// A single B/8 in a numbered identifier is a common OCR ambiguity. Other differences,
/// particularly different numeric values, remain content. ~keep
#[cfg(feature = "ocr-pipeline")]
fn confusable_band_identifier(native: &str, read: &str) -> bool {
    let mut native = native.split_whitespace();
    let mut read = read.split_whitespace();
    let mut changed = false;
    loop {
        match (native.next(), read.next()) {
            (None, None) => return changed,
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) if !changed => {
                let Some(prefix) = a.strip_suffix("-b") else {
                    return false;
                };
                if prefix.is_empty()
                    || !prefix.bytes().all(|c| c.is_ascii_digit())
                    || b.strip_suffix("-8") != Some(prefix)
                {
                    return false;
                }
                changed = true;
            }
            _ => return false,
        }
    }
}
/// Pair a confusable identifier only when the native and OCR boxes uniquely own the same
/// line. Exact and existing textual pairs have already spent their occurrences. ~keep
#[cfg(feature = "ocr-pipeline")]
fn pair_confusable_band_rows(paired: &mut PairedRows<'_>, ocr_text: &str, boxes: &PageLineBoxes) {
    let boxed_lines = boxed_row_lines(ocr_text, boxes);
    let read_at: ahash::AHashMap<usize, usize> =
        paired.lines.iter().enumerate().map(|(at, &line)| (line, at)).collect();
    let mut used = vec![false; paired.ocr.len()];
    for (at, _) in paired.pairs.iter().flatten() {
        used[*at] = true;
    }
    for (row, source) in paired.rows.iter().enumerate() {
        let key = line_key(source);
        if paired.pairs[row].is_some() || !key.contains("-b") {
            continue;
        }
        let mut matching_native = boxes.layer.iter().filter(|line| line.key == key);
        let Some(native) = matching_native.next() else { continue };
        if matching_native.next().is_some() {
            continue;
        }
        let mut owned = boxes
            .ocr
            .iter()
            .enumerate()
            .filter(|(_, line)| native.bbox.owns(&line.bbox))
            .map(|(at, _)| at);
        let Some(at) = owned.next() else { continue };
        if owned.next().is_some()
            || boxes
                .layer
                .iter()
                .filter(|line| line.bbox.owns(&boxes.ocr[at].bbox))
                .count()
                != 1
        {
            continue;
        }
        let Some(read) = boxed_lines[at].and_then(|line| read_at.get(&line)).copied() else {
            continue;
        };
        if !used[read] && confusable_band_identifier(&key, &paired.ocr[read]) {
            used[read] = true;
            paired.pairs[row] = Some((read, RowPairing::Misread));
        }
    }
}
/// The rows to put first as `LayerFirst`, with the misread OCR rows that plain OCR text holds. ~keep
#[cfg(feature = "ocr-pipeline")]
fn layer_first_of(layer: &str, restore: RowsToRestore<'_>, mut plain_rows: PlainOcrRows) -> Option<LayerFirst> {
    let mut lines = restore.rows.join("\n");
    // The rows put first are the only layer text that reaches the output: strip them once. ~keep
    let lost_glyphs = super::super::unmapped_glyphs::strip_native_fragment(&mut lines);
    // A misread row leaves only from plain OCR text: a table cell, heading, annotated or anchored
    // element keeps its row beside the native one. ~keep
    let page = plain_rows.page;
    let misread_ocr_rows: Vec<MisreadOcrRow> = restore
        .misread
        .into_iter()
        .filter(|row| plain_rows.take(&row.key))
        .map(|row| MisreadOcrRow { page, ..row })
        .collect();
    (!lines.is_empty()).then_some(LayerFirst {
        band_rule: false,
        lines,
        lost_glyphs,
        source_layer: layer.to_string(),
        misread_ocr_rows,
    })
}
/// The rows of `geometry` that the OCR text lines without a line box (the rows of a recognised
/// table) lack as well, in their order: as many rows of each key as `layer_lines_absent_from_ocr`
/// finds absent over the whole layer, so one OCR occurrence covers one native occurrence whichever
/// one each check took. With them, the OCR rows that misread one of them, from the geometry and
/// from the text. `None` when those lines hold every row. The lines with a box were the geometry's
/// work, which stays bounded to one band per layer line. ~keep
#[cfg(feature = "ocr-pipeline")]
fn rows_the_ocr_text_lacks_too<'a>(
    layer: &'a str,
    geometry: RowsToRestore<'a>,
    ocr_text: &str,
    boxes: &PageLineBoxes,
) -> Option<RowsToRestore<'a>> {
    let boxed: std::collections::HashSet<&str> = boxes.ocr.iter().map(|line| line.key.as_str()).collect();
    // Each unboxed line with the index of its line in `ocr_text`. ~keep
    let (unboxed_lines, unboxed): (Vec<usize>, Vec<&str>) = ocr_text
        .lines()
        .enumerate()
        .filter(|(_, line)| {
            let key = line_key(line);
            !key.is_empty() && !boxed.contains(key.as_str())
        })
        .unzip();
    if unboxed.is_empty() {
        return Some(geometry);
    }
    let unboxed = unboxed.join("\n");
    let text = layer_lines_absent_from_ocr(layer, &unboxed)?;
    let mut lacking = KeyCounts::new(text.rows.iter().map(|row| line_key(row)));
    let geometry_row_count = geometry.rows.len();
    let rows: Vec<&'a str> = geometry
        .rows
        .into_iter()
        .filter(|row| lacking.take(&line_key(row)))
        .collect();
    if rows.is_empty() {
        return None;
    }
    let joined = rows.join("\n");
    let from_text = layer_lines_absent_from_ocr(&joined, &unboxed).map_or_else(Vec::new, |found| found.misread);
    // A row of the unboxed text names its line in `ocr_text`. The geometry names boxed lines
    // only, so no line is named twice. ~keep
    // A boxed misread can leave only if its replacement survived the unboxed-row check. ~keep
    let mut misread = if rows.len() == geometry_row_count {
        geometry.misread
    } else {
        Vec::new()
    };
    misread.extend(from_text.into_iter().map(|row| MisreadOcrRow {
        line: row.line.and_then(|at| unboxed_lines.get(at).copied()),
        ..row
    }));
    Some(RowsToRestore { rows, misread })
}
/// The line of each OCR row of `boxes` in the page's OCR text: the n-th row with a key is the n-th
/// line with it, provided both inventories have the same number of occurrences. ~keep
#[cfg(feature = "ocr-pipeline")]
fn boxed_row_lines(ocr_text: &str, boxes: &PageLineBoxes) -> Vec<Option<usize>> {
    let mut lines: ahash::AHashMap<String, std::collections::VecDeque<usize>> = ahash::AHashMap::new();
    for (at, line) in ocr_text.lines().enumerate() {
        lines.entry(line_key(line)).or_default().push_back(at);
    }
    let boxed_counts = KeyCounts::new(boxes.ocr.iter().map(|row| row.key.clone()));
    lines.retain(|key, positions| boxed_counts.0.get(key) == Some(&positions.len()));
    boxes
        .ocr
        .iter()
        .map(|row| lines.get_mut(&row.key).and_then(std::collections::VecDeque::pop_front))
        .collect()
}
/// How often each row key occurs in a list of rows; `take` spends one occurrence. ~keep
#[cfg(feature = "ocr-pipeline")]
struct KeyCounts(ahash::AHashMap<String, usize>);
#[cfg(feature = "ocr-pipeline")]
impl KeyCounts {
    fn new(keys: impl IntoIterator<Item = String>) -> Self {
        let mut counts = ahash::AHashMap::new();
        for key in keys {
            *counts.entry(key).or_default() += 1;
        }
        Self(counts)
    }
    /// How many occurrences `key` has. ~keep
    fn count(&self, key: &str) -> usize {
        self.0.get(key).copied().unwrap_or(0)
    }
    /// Whether `key` had an occurrence left, which is spent. ~keep
    fn take(&mut self, key: &str) -> bool {
        match self.0.get_mut(key) {
            Some(left) if *left > 0 => {
                *left -= 1;
                true
            }
            _ => false,
        }
    }
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(super) use matched_layer_occurrences::MatchedLayerOccurrences;

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[path = "document/matched_layer_occurrences.rs"]
mod matched_layer_occurrences;

#[cfg(feature = "ocr-pipeline")]
#[path = "document/restored_row_budget.rs"]
pub(crate) mod restored_row_budget;

#[cfg(all(test, feature = "ocr-pipeline"))]
#[path = "document/restored_row_budget_tests.rs"]
mod restored_row_budget_tests;

#[cfg(all(test, feature = "ocr-pipeline"))]
#[path = "document/restored_row_copy_tests.rs"]
mod restored_row_copy_tests;

/// The restored native rows, then the OCR text of a page without the rows that misread one of
/// them. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(crate) fn text_with_layer_first(ocr_text: &str, first: &LayerFirst) -> String {
    if first.lines.trim().is_empty() {
        return ocr_text.to_string();
    }
    if first.misread_ocr_rows.is_empty() {
        return format!("{}\n\n{ocr_text}", first.lines);
    }
    let misread = misread_lines(ocr_text, &first.misread_ocr_rows);
    let kept: Vec<&str> = ocr_text
        .lines()
        .enumerate()
        .filter(|(at, _)| !misread.contains(at))
        .map(|(_, line)| line)
        .collect();
    if kept.iter().all(|line| line.trim().is_empty()) {
        return first.lines.clone();
    }
    let newline = if ocr_text.ends_with('\n') { "\n" } else { "" };
    format!("{}\n\n{}{newline}", first.lines, kept.join("\n"))
}
/// Resolve an exact line, or a unique text-only occurrence when no line was recorded. ~keep
#[cfg(feature = "ocr-pipeline")]
fn flat_misread_line(keys: &[String], row: &MisreadOcrRow) -> Option<usize> {
    if let Some(at) = row.line {
        return keys.get(at).is_some_and(|key| *key == row.key).then_some(at);
    }
    if row.bbox.is_some() {
        return None;
    }
    let mut matches = keys.iter().enumerate().filter(|(_, key)| **key == row.key);
    let (at, _) = matches.next()?;
    matches.next().is_none().then_some(at)
}

#[cfg(feature = "ocr-pipeline")]
fn misread_lines(ocr_text: &str, rows: &[MisreadOcrRow]) -> ahash::AHashSet<usize> {
    let keys: Vec<String> = ocr_text.lines().map(line_key).collect();
    rows.iter().filter_map(|row| flat_misread_line(&keys, row)).collect()
}

#[cfg(feature = "ocr-pipeline")]
type StructuredMisreadLine = (usize, usize);

/// The OCR text of a band page and the structured page, keyed once: how often each key occurs in the
/// lines of the OCR text, and in the lines of the elements and table cells (all of them, and by page).
/// Off the band rule the OCR text is not read, so the inventory is empty. ~keep
#[cfg(feature = "ocr-pipeline")]
struct PageInventory<'a> {
    flat_keys: &'a [String],
    flat: KeyCounts,
    structured: StructuredRowCounts,
}
#[cfg(feature = "ocr-pipeline")]
impl<'a> PageInventory<'a> {
    fn none() -> Self {
        Self {
            flat_keys: &[],
            flat: KeyCounts::new([]),
            structured: StructuredRowCounts::default(),
        }
    }
    fn of(flat_keys: &'a [String], doc: &crate::types::internal::InternalDocument) -> Self {
        Self {
            flat_keys,
            flat: KeyCounts::new(flat_keys.iter().cloned()),
            structured: StructuredRowCounts::new(doc),
        }
    }
}

/// How many lines with each key the elements and table cells of a structured page hold. ~keep
#[cfg(feature = "ocr-pipeline")]
#[derive(Default)]
struct StructuredRowCounts {
    all: ahash::AHashMap<String, usize>,
    by_page: ahash::AHashMap<(u32, String), usize>,
}
#[cfg(feature = "ocr-pipeline")]
impl StructuredRowCounts {
    fn new(doc: &crate::types::internal::InternalDocument) -> Self {
        let mut counts = Self::default();
        let elements = doc.elements.iter().map(|element| (element.page, element.text.as_str()));
        let cells = doc.tables.iter().flat_map(|table| {
            table
                .cells
                .iter()
                .flatten()
                .map(|cell| (Some(table.page_number), cell.as_str()))
        });
        for (page, text) in elements.chain(cells) {
            for line in text.lines() {
                #[cfg(test)]
                STRUCTURED_LINES_KEYED.with(|keyed| keyed.set(keyed.get() + 1));
                let key = line_key(line);
                if let Some(page) = page {
                    *counts.by_page.entry((page, key.clone())).or_default() += 1;
                }
                *counts.all.entry(key).or_default() += 1;
            }
        }
        counts
    }
    /// The lines with the row's key on `page` (on the row's page, when it names one; on every page
    /// when neither does). ~keep
    fn count(&self, page: Option<u32>, row: &MisreadOcrRow) -> usize {
        match page.or(row.page) {
            Some(page) => self.by_page.get(&(page, row.key.clone())).copied().unwrap_or(0),
            None => self.all.get(&row.key).copied().unwrap_or(0),
        }
    }
}

/// Index every candidate, including protected elements, so a duplicate cannot stand in for the
/// selected line unless its geometry gives it a unique owner, or its line in the keys of the page's OCR
/// text gives it its occurrence. ~keep
#[cfg(feature = "ocr-pipeline")]
fn structured_misread_lines(
    doc: &crate::types::internal::InternalDocument,
    page: Option<u32>,
    rows: &[MisreadOcrRow],
    inventory: &PageInventory,
) -> Vec<Option<StructuredMisreadLine>> {
    let mut candidates: ahash::AHashMap<String, Vec<StructuredMisreadLine>> = ahash::AHashMap::new();
    for (index, element) in doc.elements.iter().enumerate() {
        if page.is_none_or(|page| element.page == Some(page)) {
            for (line, text) in element.text.lines().enumerate() {
                candidates.entry(line_key(text)).or_default().push((index, line));
            }
        }
    }
    rows.iter()
        .map(|row| {
            let found = candidates.get(&row.key)?;
            // When the OCR text holds the key more often than the page's elements and table cells, a
            // pass took lines of it out of the structure, and no line left can be told to stand for the
            // row. Only the band rule passes `flat_keys`, and its rows carry no box. ~keep
            if inventory.flat.count(&row.key) > inventory.structured.count(page, row) {
                return None;
            }
            unique_structured_misread(doc, row, found)
                .or_else(|| occurrence_structured_misread(doc, row, found, inventory))
        })
        .collect()
}

/// The lines of `candidates` on the row's page, when it names one. ~keep
#[cfg(feature = "ocr-pipeline")]
fn rows_on_page(
    doc: &crate::types::internal::InternalDocument,
    row: &MisreadOcrRow,
    candidates: &[StructuredMisreadLine],
) -> Vec<StructuredMisreadLine> {
    candidates
        .iter()
        .copied()
        .filter(|&(index, _)| row.page.is_none_or(|page| doc.elements[index].page == Some(page)))
        .collect()
}

/// The structured line of a band-rule misread row whose key has more than one line on the page: the
/// n-th line with the key in element order stands for the n-th line with the key in the OCR text, so
/// each paired OCR row leaves one for one and an unpaired one stays. Only when both hold the key
/// equally often and every line with it is plain OCR text. ~keep
#[cfg(feature = "ocr-pipeline")]
fn occurrence_structured_misread(
    doc: &crate::types::internal::InternalDocument,
    row: &MisreadOcrRow,
    candidates: &[StructuredMisreadLine],
    inventory: &PageInventory,
) -> Option<StructuredMisreadLine> {
    let flat_keys = inventory.flat_keys;
    let line = row.line.filter(|&line| flat_keys.get(line) == Some(&row.key))?;
    let on_page = rows_on_page(doc, row, candidates);
    if on_page.len() != inventory.flat.count(&row.key)
        || !on_page
            .iter()
            .all(|&(index, _)| holds_plain_ocr_rows(&doc.elements[index]))
    {
        return None;
    }
    let rank = flat_keys[..line].iter().filter(|key| **key == row.key).count();
    on_page.get(rank).copied()
}

#[cfg(feature = "ocr-pipeline")]
fn unique_structured_misread(
    doc: &crate::types::internal::InternalDocument,
    row: &MisreadOcrRow,
    candidates: &[StructuredMisreadLine],
) -> Option<StructuredMisreadLine> {
    let mut found = candidates.iter().copied().filter(|&(index, _)| {
        let element = &doc.elements[index];
        row.page.is_none_or(|page| element.page == Some(page))
            && row.bbox.is_none_or(|line| {
                element.bbox.is_some_and(|block| {
                    line.owns(&LineBox {
                        left: block.x0 as f32,
                        top: block.y0 as f32,
                        right: block.x1 as f32,
                        bottom: block.y1 as f32,
                    })
                })
            })
    });
    let at = found.next()?;
    (found.next().is_none() && holds_plain_ocr_rows(&doc.elements[at.0])).then_some(at)
}

/// The structured line of each OCR line that a case-only copy fills. The OCR text and the page's
/// elements are matched by the exact text of the line, case included, and by its order among the
/// lines with that text: the n-th flat line pairs with the n-th structured line. A row has no
/// pair, and its OCR line stays, when the two sides hold the text a different number of times or
/// a line with it is not plain OCR text. ~keep
#[cfg(feature = "ocr-pipeline")]
fn structured_lines_by_text(
    doc: &crate::types::internal::InternalDocument,
    page: Option<u32>,
    ocr_text: &str,
    rows: &[MisreadOcrRow],
) -> Vec<Option<StructuredMisreadLine>> {
    let flat: Vec<&str> = ocr_text.lines().map(str::trim).collect();
    let mut by_text: ahash::AHashMap<&str, Vec<StructuredMisreadLine>> = ahash::AHashMap::new();
    for (index, element) in doc.elements.iter().enumerate() {
        if page.is_none_or(|page| element.page == Some(page)) {
            for (line, text) in element.text.lines().enumerate() {
                by_text.entry(text.trim()).or_default().push((index, line));
            }
        }
    }
    rows.iter()
        .map(|row| {
            let at = row.line?;
            let text = *flat.get(at)?;
            let found = by_text.get(text)?;
            let held = flat.iter().filter(|line| **line == text).count();
            if found.len() != held
                || !found
                    .iter()
                    .all(|&(index, _)| holds_plain_ocr_rows(&doc.elements[index]))
            {
                return None;
            }
            let rank = flat[..at].iter().filter(|line| **line == text).count();
            found.get(rank).copied()
        })
        .collect()
}

/// Put layer lines first on a structured OCR document, before its first element of `page`
/// (before the first element when `page` is `None`, or when no element belongs to the page).
/// Relationships shift by the number of layer elements; the layer holds no table or image. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(super) fn insert_layer_into_document(
    doc: &mut crate::types::internal::InternalDocument,
    page: Option<u32>,
    layer: &str,
) {
    let at = page
        .and_then(|page| doc.elements.iter().position(|element| element.page == Some(page)))
        .unwrap_or(0);
    let mut layer_elements = flat_ocr_page_document(layer).elements;
    for element in &mut layer_elements {
        element.page = page;
    }
    insert_elements(doc, at, layer_elements);
}

/// Insert `elements` before the element at `at`. Each relationship keeps its elements. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) fn insert_elements(
    doc: &mut crate::types::internal::InternalDocument,
    at: usize,
    elements: Vec<crate::types::internal::InternalElement>,
) {
    use crate::types::internal::RelationshipTarget;

    let shift = elements.len() as u32;
    let at_u32 = at as u32;
    for relationship in &mut doc.relationships {
        if relationship.source >= at_u32 {
            relationship.source += shift;
        }
        if let RelationshipTarget::Index(index) = &mut relationship.target
            && *index >= at_u32
        {
            *index += shift;
        }
    }
    doc.elements.splice(at..at, elements);
}

/// Restore native rows on a structured OCR document. The OCR rows that misread a restored row
/// leave the plain OCR text elements of `page` (of every page when `page` is `None`), each only
/// on the page it was matched on, an element left without text leaves the document, and the
/// restored rows go first. Every other OCR row, annotation, anchor and rich payload is unchanged.
/// ~keep
#[cfg(all(test, feature = "ocr-pipeline"))]
pub(super) fn put_layer_first_in_document(
    doc: &mut crate::types::internal::InternalDocument,
    page: Option<u32>,
    first: &LayerFirst,
) {
    if !first.misread_ocr_rows.is_empty() {
        let positions = structured_misread_lines(doc, page, &first.misread_ocr_rows, &PageInventory::none());
        remove_misread_rows_from_document(doc, &positions.into_iter().flatten().collect());
    }
    insert_layer_into_document(doc, page, &first.lines);
}
/// Remove the certified element/line pairs and any element left without text. Relationships of a
/// removed element go with it; the others move down by the elements removed before them. ~keep
#[cfg(feature = "ocr-pipeline")]
fn remove_misread_rows_from_document(
    doc: &mut crate::types::internal::InternalDocument,
    positions: &ahash::AHashSet<StructuredMisreadLine>,
) {
    use crate::types::internal::RelationshipTarget;

    if positions.is_empty() {
        return;
    }
    let mut emptied = Vec::new();
    for (at, element) in doc.elements.iter_mut().enumerate() {
        let before = element.text.lines().count();
        let kept: Vec<&str> = element
            .text
            .lines()
            .enumerate()
            .filter_map(|(line, text)| (!positions.contains(&(at, line))).then_some(text))
            .collect();
        if kept.len() == before {
            continue;
        }
        if kept.is_empty() {
            emptied.push(at);
        } else {
            let text = kept.join("\n");
            element.text = text;
        }
    }
    for at in emptied.into_iter().rev() {
        let at_u32 = at as u32;
        doc.elements.remove(at);
        doc.relationships.retain(|relationship| {
            relationship.source != at_u32 && relationship.target != RelationshipTarget::Index(at_u32)
        });
        for relationship in &mut doc.relationships {
            if relationship.source > at_u32 {
                relationship.source -= 1;
            }
            if let RelationshipTarget::Index(index) = &mut relationship.target
                && *index > at_u32
            {
                *index -= 1;
            }
        }
    }
}

#[cfg(pdf_ocr)]
pub(super) fn finish_mixed_layer_prepend(
    text: &mut String,
    structured: Option<&mut crate::types::internal::InternalDocument>,
    first: &LayerFirst,
) {
    finish_layer_prepend_on_page(text, structured, None, first);
}

#[cfg(feature = "ocr-pipeline")]
fn finish_layer_prepend_on_page(
    text: &mut String,
    structured: Option<&mut crate::types::internal::InternalDocument>,
    page: Option<u32>,
    first: &LayerFirst,
) {
    if first.lines.trim().is_empty() {
        return;
    }
    let Some(doc) = structured else {
        if first.band_rule {
            *text = text_with_layer_first(text, first);
            return;
        }
        let removed = misread_lines(text, &first.misread_ocr_rows);
        let first = restored_row_budget::without_covered_words(first, text, &removed);
        *text = text_with_layer_first(text, &first);
        return;
    };
    let mut certified = LayerFirst {
        band_rule: false,
        lines: first.lines.clone(),
        lost_glyphs: first.lost_glyphs,
        source_layer: first.source_layer.clone(),
        misread_ocr_rows: Vec::new(),
    };
    let mut removed_from_document = ahash::AHashSet::new();
    if !first.misread_ocr_rows.is_empty() {
        let keys: Vec<_> = text.lines().map(line_key).collect();
        // Only rows the band rule paired read the OCR text to give up or pick a structured line;
        // any other row leaves only with the structured line found for it. ~keep
        let inventory = if first.band_rule {
            PageInventory::of(&keys, doc)
        } else {
            PageInventory::none()
        };
        let positions = structured_misread_lines(doc, page, &first.misread_ocr_rows, &inventory);
        let mut pairs = Vec::new();
        let mut flat_counts = ahash::AHashMap::new();
        let mut structured_counts = ahash::AHashMap::new();
        // On a band page, the lines of each key that the OCR text holds and the elements and table
        // cells no longer do were taken out of the structure after the decision read them as plain
        // OCR text (the running-header pass of a run does this): nothing is left to protect, so as
        // many rows of the key leave on their text line alone. ~keep
        let mut taken_out = KeyCounts(
            first
                .misread_ocr_rows
                .iter()
                .filter(|_| first.band_rule)
                .map(|row| {
                    let left = inventory.structured.count(page, row);
                    (row.key.clone(), inventory.flat.count(&row.key).saturating_sub(left))
                })
                .collect(),
        );
        for (row, position) in first.misread_ocr_rows.iter().zip(positions) {
            let Some(flat) = flat_misread_line(&keys, row) else {
                continue;
            };
            if position.is_none() && !taken_out.take(&row.key) {
                continue;
            }
            *flat_counts.entry(flat).or_insert(0) += 1;
            if let Some(structured) = position {
                *structured_counts.entry(structured).or_insert(0) += 1;
            }
            pairs.push((row, flat, position));
        }
        let mut positions = ahash::AHashSet::new();
        for (row, flat, structured) in pairs {
            if flat_counts[&flat] == 1 && structured.is_none_or(|at| structured_counts[&at] == 1) {
                certified.misread_ocr_rows.push(row.clone());
                positions.extend(structured);
            }
        }
        removed_from_document = positions;
    }
    // The word budget reads the rows that `layer_lines_to_put_first` restores; band rows print as the
    // band rule paired them. A paired OCR row misreads its restored row, so it is no copy of it,
    // whether it leaves or stays. ~keep
    let written = if first.band_rule {
        certified
    } else {
        let paired = misread_lines(text, &first.misread_ocr_rows);
        let mut written = restored_row_budget::without_covered_words(&certified, text, &paired);
        // An OCR line that a case-only copy fills leaves the flat text and the structured page
        // together, or stays in both. ~keep
        let filled = written.misread_ocr_rows.split_off(certified.misread_ocr_rows.len());
        let positions = structured_lines_by_text(doc, page, text, &filled);
        for (row, position) in filled.into_iter().zip(positions) {
            if let Some(position) = position {
                removed_from_document.insert(position);
                written.misread_ocr_rows.push(row);
            }
        }
        written
    };
    if written.lines.trim().is_empty() {
        return;
    }
    remove_misread_rows_from_document(doc, &removed_from_document);
    insert_layer_into_document(doc, page, &written.lines);
    *text = text_with_layer_first(text, &written);
}

/// The page's noise verdict in a whole-document run: `None` when the noise gate discarded the OCR
/// text of the page, else whether the page has the noise verdict. A page with no verdict has
/// not. ~keep
#[cfg(feature = "ocr-pipeline")]
fn run_page_noise_verdict(verdicts: &[super::scoring::OcrPageNoiseVerdict], page: u32) -> Option<bool> {
    let mut of_page = verdicts
        .iter()
        .filter(|verdict| verdict.page_index as u32 + 1 == page)
        .peekable();
    let has_verdict = of_page.peek().is_some();
    let noise = of_page.any(|verdict| !verdict.discarded);
    (noise || !has_verdict).then_some(noise)
}
/// The page texts of a whole-document run as its flat text holds them: joined with a page marker
/// or a blank line. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(in crate::extractors::pdf) fn join_run_pages(
    page_texts: &[String],
    marker_format: Option<&str>,
    page_index_offset: usize,
) -> String {
    let mut joined = String::new();
    for (i, page_text) in page_texts.iter().enumerate() {
        joined.push_str(&super::super::ocr_page_prefix(marker_format, i, page_index_offset));
        joined.push_str(page_text);
    }
    joined
}
/// For a whole-document OCR run: put the text layer first on every page whose OCR text got the
/// recognition-noise verdict or confirms the layer (see [`layer_lines_to_put_first`]), in the
/// flat text, the page texts and the structured document. A page whose noise verdict discarded
/// its OCR text keeps none. The run has already scored and chosen its stage on the OCR text
/// alone. ~keep
#[cfg(feature = "ocr-pipeline")]
#[derive(Default)]
pub(super) enum NativePrepend {
    #[default]
    Original,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    Recovered(String, String),
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    Abstain,
}

#[cfg(feature = "ocr-pipeline")]
impl NativePrepend {
    pub(super) fn inputs<'a>(&'a self, source: &'a str, read: &'a str) -> Option<(&'a str, &'a str)> {
        match self {
            Self::Original => Some((source, read)),
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            Self::Recovered(source, read) => Some((source, read)),
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            Self::Abstain => None,
        }
    }
}

#[cfg(all(test, feature = "ocr-pipeline"))]
pub(super) fn put_layers_first_in_run(
    text: &mut String,
    page_texts: &mut [String],
    doc: Option<&mut crate::types::internal::InternalDocument>,
    layers: PageLayers<'_>,
    verdicts: &[super::scoring::OcrPageNoiseVerdict],
    page_index_offset: usize,
    config: &ExtractionConfig,
) -> usize {
    put_layers_first_in_run_with_recovered_rows(
        text,
        page_texts,
        doc,
        layers,
        verdicts,
        page_index_offset,
        config,
        &ahash::AHashMap::new(),
        |_, _, _| NativePrepend::Original,
    )
}

#[cfg(feature = "ocr-pipeline")]
#[expect(
    clippy::too_many_arguments,
    reason = "updates document and page projections together with per-page recovery"
)]
pub(super) fn put_layers_first_in_run_with_recovered_rows(
    text: &mut String,
    page_texts: &mut [String],
    mut doc: Option<&mut crate::types::internal::InternalDocument>,
    layers: PageLayers<'_>,
    verdicts: &[super::scoring::OcrPageNoiseVerdict],
    page_index_offset: usize,
    config: &ExtractionConfig,
    band_redrawn: &ahash::AHashMap<u32, ahash::AHashSet<String>>,
    remaining: impl Fn(u32, &str, &str) -> NativePrepend,
) -> usize {
    let marker_format = super::super::ocr_page_marker_format(config);
    let thresholds = config
        .ocr
        .as_ref()
        .and_then(|ocr| ocr.quality_thresholds.clone())
        .unwrap_or_default();
    // The flat text is rebuilt from the pages, never searched for a page text: identical pages
    // would match the wrong one.
    let flat_is_page_join = join_run_pages(page_texts, marker_format, page_index_offset) == *text;
    let mut pages: Vec<u32> = layers.lines.keys().copied().collect();
    pages.sort_unstable();
    let mut lost_glyphs = 0usize;
    for page in pages {
        let Some(layer) = layers.lines.get(&page) else { continue };
        let Some(noise_verdict) = run_page_noise_verdict(verdicts, page) else {
            continue;
        };
        let Some(page_text) = (page as usize)
            .checked_sub(page_index_offset + 1)
            .and_then(|local| page_texts.get_mut(local))
        else {
            continue;
        };
        let recovered = remaining(page, layer, page_text);
        let Some((source, read)) = recovered.inputs(layer, page_text) else {
            continue;
        };
        let plain_rows = PlainOcrRows::of_page(doc.as_deref(), Some(page));
        let first = if layers.band_kept.contains(&page) {
            let none = ahash::AHashSet::new();
            band_lines_to_put_first_with_boxes(
                source,
                read,
                plain_rows,
                band_redrawn.get(&page).unwrap_or(&none),
                layers
                    .boxes
                    .get(&page)
                    .filter(|_| matches!(recovered, NativePrepend::Original)),
            )
        } else {
            layer_lines_to_put_first(
                source,
                read,
                noise_verdict,
                &thresholds,
                layers
                    .boxes
                    .get(&page)
                    .filter(|_| matches!(recovered, NativePrepend::Original)),
                plain_rows,
            )
        };
        let Some(first) = first else {
            continue;
        };
        lost_glyphs = lost_glyphs.saturating_add(first.lost_glyphs);
        if first.lines.is_empty() {
            continue;
        }
        finish_layer_prepend_on_page(page_text, doc.as_deref_mut(), Some(page), &first);
    }
    if flat_is_page_join {
        *text = join_run_pages(page_texts, marker_format, page_index_offset);
    }
    lost_glyphs
}
/// Attach a page's OCR tables and OCR elements to its structured document.
///
/// The mixed route used to discard both (#60): only `ocr_internal_document` was kept,
/// so tables recognised on an OCR'd page and every word-level bounding box were lost.
#[cfg(pdf_ocr)]
pub(super) fn attach_page_ocr_payload(
    doc: &mut crate::types::internal::InternalDocument,
    tables: Vec<crate::types::Table>,
    elements: Vec<crate::types::OcrElement>,
    page_number: u32,
) {
    if doc.tables.is_empty() {
        doc.tables = tables;
    }
    if !elements.is_empty() {
        let mut elements = elements;
        for element in &mut elements {
            element.page_number = page_number;
        }
        doc.prebuilt_ocr_elements.get_or_insert_with(Vec::new).extend(elements);
    }
}
#[cfg(feature = "ocr-pipeline")]
fn source_strip_frames(metadata: &crate::types::Metadata) -> Vec<serde_json::Value> {
    use crate::ocr_metadata_keys::{
        OCR_SOURCE_STRIP_ORIGINAL_FRAME_METADATA_KEY, OCR_SOURCE_STRIP_ORIGINAL_FRAMES_METADATA_KEY,
    };
    if let Some(frames) = metadata
        .additional
        .get(OCR_SOURCE_STRIP_ORIGINAL_FRAMES_METADATA_KEY)
        .and_then(serde_json::Value::as_array)
    {
        return frames.iter().filter(|frame| frame.is_object()).cloned().collect();
    }
    metadata
        .additional
        .get(OCR_SOURCE_STRIP_ORIGINAL_FRAME_METADATA_KEY)
        .filter(|frame| frame.is_object())
        .cloned()
        .into_iter()
        .collect()
}

#[cfg(feature = "ocr-pipeline")]
fn store_source_strip_frames(metadata: &mut crate::types::Metadata, frames: Vec<serde_json::Value>) {
    use crate::ocr_metadata_keys::{
        OCR_SOURCE_STRIP_ORIGINAL_FRAME_METADATA_KEY, OCR_SOURCE_STRIP_ORIGINAL_FRAMES_METADATA_KEY,
    };
    if let Some(first) = frames.first() {
        metadata
            .additional
            .insert(OCR_SOURCE_STRIP_ORIGINAL_FRAME_METADATA_KEY.into(), first.clone());
        metadata
            .additional
            .insert(OCR_SOURCE_STRIP_ORIGINAL_FRAMES_METADATA_KEY.into(), frames.into());
    }
}

#[cfg(feature = "ocr-pipeline")]
pub(super) fn copy_source_strip_frames(source: &crate::types::Metadata, target: &mut crate::types::Metadata) {
    store_source_strip_frames(target, source_strip_frames(source));
}

#[cfg(feature = "ocr-pipeline")]
pub(crate) fn merge_source_strip_frames(
    doc: &mut crate::types::internal::InternalDocument,
    replacements: &ahash::AHashMap<u32, String>,
    pages: &ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
) {
    let mut accepted = pages
        .iter()
        .filter(|(page, _)| replacements.get(page).is_some_and(|text| !text.trim().is_empty()))
        .collect::<Vec<_>>();
    accepted.sort_unstable_by_key(|(page, _)| **page);
    let frames = accepted
        .into_iter()
        .flat_map(|(&page, document)| {
            source_strip_frames(&document.metadata)
                .into_iter()
                .filter_map(move |frame| {
                    let mut frame = frame.as_object()?.clone();
                    // Detached stages number their lone page locally; the accepted page map owns
                    // the document identity. ~keep
                    frame.insert("page_number".into(), page.into());
                    Some(serde_json::Value::Object(frame))
                })
        })
        .collect();
    store_source_strip_frames(&mut doc.metadata, frames);
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(super) fn certified_scan_html_rows<'a>(
    config: &ExtractionConfig,
    lazy_pdf_page_count: usize,
    builtin_tesseract: bool,
    doc: &'a crate::types::internal::InternalDocument,
) -> Option<&'a str> {
    use crate::types::internal::MARKDOWN_ROW_LINES_ATTRIBUTE;

    if lazy_pdf_page_count != 1
        || config.output_format != crate::core::config::OutputFormat::Html
        || config.result_format != crate::types::ResultFormat::Unified
        || config.include_document_structure
        || !builtin_tesseract
    {
        return None;
    }
    let [element] = doc.elements.as_slice() else {
        return None;
    };
    element
        .attributes
        .as_ref()
        .is_some_and(|attrs| attrs.contains_key(MARKDOWN_ROW_LINES_ATTRIBUTE))
        .then_some(element.text.as_str())
}

#[cfg(pdf_ocr)]
pub(super) fn certify_scan_html_paragraph(doc: &mut crate::types::internal::InternalDocument, rows: &str) {
    use crate::types::internal::{ElementKind, MARKDOWN_ROW_LINES_ATTRIBUTE};

    let [paragraph] = doc.elements.as_mut_slice() else {
        return;
    };
    if !doc.tables.is_empty()
        || paragraph.kind != ElementKind::Paragraph
        || paragraph.layer != crate::types::ContentLayer::Body
        || !paragraph.annotations.is_empty()
        || !paragraph.ocr_source_spans.is_empty()
        || !paragraph.text.split_whitespace().eq(rows.split_whitespace())
    {
        return;
    }

    paragraph.text = rows.to_owned();
    paragraph
        .attributes
        .get_or_insert_with(Default::default)
        .insert(MARKDOWN_ROW_LINES_ATTRIBUTE.to_string(), String::new());
}

/// Certify `rebuilt` again when `previous`, the page document it replaces, held a certified
/// paragraph. The mixed route rebuilds each page from its paragraphs for structured output,
/// which drops the certificate the page read earned. ~keep
#[cfg(pdf_ocr)]
pub(super) fn recertify_scan_html_paragraph(
    previous: &crate::types::internal::InternalDocument,
    rebuilt: &mut crate::types::internal::InternalDocument,
) {
    use crate::types::internal::{ElementKind, MARKDOWN_ROW_LINES_ATTRIBUTE};

    if let [paragraph] = previous.elements.as_slice()
        && paragraph.kind == ElementKind::Paragraph
        && paragraph
            .attributes
            .as_ref()
            .is_some_and(|attrs| attrs.contains_key(MARKDOWN_ROW_LINES_ATTRIBUTE))
    {
        certify_scan_html_paragraph(rebuilt, &paragraph.text);
    }
}

/// Copy the payload fields that a page document already carried before the document-global
/// restructuring heuristic (`heuristically_restructured_ocr_pages`, in `pipeline.rs`) rebuilt
/// it: the heuristic's combined document has no notion of the backend's raw per-word OCR
/// elements, this page's earlier warnings, or its OCR coordinate frame -- all three come from
/// the page document `build_mixed_ocr_page_document`/`build_pipeline_ocr_page_document` already
/// built. Missing the frame here silently drops it from every non-`Plain` mixed-route output
/// while every other unit test stays green, because the heuristic only runs when structured
/// output is requested (GH#1645).
#[cfg(pdf_ocr)]
pub(super) fn carry_page_ocr_payload_forward(
    existing: &crate::types::internal::InternalDocument,
    new_page_doc: &mut crate::types::internal::InternalDocument,
) {
    new_page_doc.prebuilt_ocr_elements = existing.prebuilt_ocr_elements.clone();
    new_page_doc.processing_warnings = existing.processing_warnings.clone();
    new_page_doc.ocr_coordinate_frame = existing.ocr_coordinate_frame;
    copy_source_strip_frames(&existing.metadata, &mut new_page_doc.metadata);
    if let Some(modes) = existing
        .metadata
        .additional
        .get(crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY)
    {
        new_page_doc.metadata.additional.insert(
            std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY),
            modes.clone(),
        );
    }
}
/// Rescale an OCR backend's pixel-space bounding boxes into the PDF page's own
/// coordinate space before its structured document is assembled (#1423).
///
/// On non-OCR pages, `document.nodes[].bbox`, `pages[].hierarchy.blocks[].bbox`, and
/// `chunks[].metadata.page_spans[].bbox` are all in PDF points with a bottom-left
/// origin. On OCR'd pages they previously stayed in raw Tesseract raster pixels
/// (top-left origin), with no field anywhere reporting the raster size needed to
/// convert them back.
///
/// `element` bboxes (word/line/block boxes from the OCR document) are only scaled
/// from pixels to points here, still top-left; `ocr_doc_to_paragraphs`
/// (`crate::pdf::structure::adapters::pdf_block_bbox`) performs the top-left ->
/// bottom-left flip further down the pipeline using the page height passed to
/// [`assemble_mixed_ocr_page_document`] — which must therefore be in points, not
/// raster pixels, from this point on.
///
/// `table` bounding boxes are copied through unchanged by every later step (no flip
/// is applied to them anywhere else in the pipeline), so this function performs the
/// full pixel-to-point conversion *and* the y-flip for those directly, matching the
/// bottom-left/points contract documented on [`crate::types::Table::bounding_box`].
#[cfg(all(test, feature = "ocr"))]
pub(super) fn rescale_ocr_bboxes_to_page_points(
    doc: Option<&mut crate::types::internal::InternalDocument>,
    tables: &mut [crate::types::Table],
    image_width_px: u32,
    image_height_px: u32,
    page_width_pt: f32,
    page_height_pt: f32,
) {
    rescale_ocr_bboxes_to_page_box(
        doc,
        tables,
        image_width_px,
        image_height_px,
        PageBoxPt::from_size((page_width_pt, page_height_pt)),
    );
}

/// Convert OCR raster-pixel boxes into the PDF page frame described by `page_box`: raw
/// PDF user-space points with the origin at the page's MediaBox lower-left corner, not at
/// `(0, 0)`.
///
/// `Table::bounding_box` uses the page frame; this conversion applies both the MediaBox
/// origin offset and the top-left to bottom-left flip so tables written from OCR/raster
/// routes agree with native PDF tables, hierarchy boxes and vector geometry.
///
/// Document element bboxes stay in the relative page extent here; their callers apply the
/// top-left to bottom-left flip with the page extent. Passing the padding/origin-free extent
/// keeps that existing contract unchanged.
#[cfg(pdf_ocr)]
pub(super) fn rescale_ocr_bboxes_to_page_box(
    doc: Option<&mut crate::types::internal::InternalDocument>,
    tables: &mut [crate::types::Table],
    image_width_px: u32,
    image_height_px: u32,
    page_box: PageBoxPt,
) {
    if image_width_px == 0 || image_height_px == 0 {
        // No raster dimensions to convert from (e.g. a synthetic/test document with
        // no rendered page behind it) — leave bboxes as-is rather than dividing by
        // zero or fabricating a scale factor.
        return;
    }
    let scale_x = f64::from(page_box.width()) / f64::from(image_width_px);
    let scale_y = f64::from(page_box.height()) / f64::from(image_height_px);

    if let Some(doc) = doc {
        rescale_document_bboxes(doc, scale_x, scale_y, tables);
    }

    for table in tables.iter_mut() {
        if let Some(bbox) = table.bounding_box.as_mut() {
            // `convert_ocr_table` (crates/xberg/src/ocr/tesseract_backend.rs) stores the
            // raw pixel rect verbatim as {x0: left, y0: top, x1: right, y1: bottom} —
            // top-left origin, unscaled pixels. Convert to the page frame (MediaBox origin
            // plus bottom-left y) in one step.
            *bbox = page_box.pixel_bbox_to_page_points(*bbox, image_width_px, image_height_px);
        }
    }
}
/// ~keep Coordinate contract of the consumer of a public OCR contribution.
/// Detached PDF stages use the same bottom-left raster frame as assembled hOCR;
/// their page owner subsequently scales that canonical frame to PDF points.
#[cfg(pdf_ocr)]
pub(super) enum PublicOcrOutputFrame {
    ImagePixels,
    PdfRaster { processed: (u32, u32), raster: (u32, u32) },
    PdfPage { raster: (u32, u32), page_box: PageBoxPt },
}

#[cfg(pdf_ocr)]
pub(super) fn place_public_ocr_bboxes(doc: &mut crate::types::internal::InternalDocument, frame: PublicOcrOutputFrame) {
    let height = match frame {
        PublicOcrOutputFrame::ImagePixels => return,
        PublicOcrOutputFrame::PdfRaster { processed, raster } => {
            if processed.0 != 0 && processed.1 != 0 {
                rescale_document_bboxes(
                    doc,
                    f64::from(raster.0) / f64::from(processed.0),
                    f64::from(raster.1) / f64::from(processed.1),
                    &[],
                );
                // Detached page owners scale-flip table rectangles later; preserve their top-left raster origin. ~keep
                for bbox in doc.tables.iter_mut().filter_map(|table| table.bounding_box.as_mut()) {
                    bbox.x0 *= f64::from(raster.0) / f64::from(processed.0);
                    bbox.x1 *= f64::from(raster.0) / f64::from(processed.0);
                    bbox.y0 *= f64::from(raster.1) / f64::from(processed.1);
                    bbox.y1 *= f64::from(raster.1) / f64::from(processed.1);
                }
            }
            f64::from(raster.1)
        }
        PublicOcrOutputFrame::PdfPage { raster, page_box } => {
            let mut tables = std::mem::take(&mut doc.tables);
            rescale_ocr_bboxes_to_page_box(Some(doc), &mut tables, raster.0, raster.1, page_box);
            doc.tables = tables;
            f64::from(page_box.height())
        }
    };
    flip_document_bboxes_to_bottom_left(doc, height);
}

/// Put the paragraph elements of a document that a pipeline stage assembled into the frame of the
/// render (#4836).
///
/// The stage assembles them from paragraphs in the frame of the image that the backend processed
/// (`processed`). A backend that resamples the render makes that frame larger than `render`, the
/// frame of the tables of the same document. Table elements are skipped: their boxes come from the
/// tables. A degenerate frame changes nothing.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
pub(super) fn assembled_paragraphs_to_render_frame(
    doc: &mut crate::types::internal::InternalDocument,
    processed: (u32, u32),
    render: (u32, u32),
) {
    if processed == render || processed.0 == 0 || processed.1 == 0 || render.0 == 0 || render.1 == 0 {
        return;
    }
    let scale_x = f64::from(render.0) / f64::from(processed.0);
    let scale_y = f64::from(render.1) / f64::from(processed.1);
    for element in &mut doc.elements {
        if matches!(element.kind, crate::types::internal::ElementKind::Table { .. }) {
            continue;
        }
        if let Some(bbox) = element.bbox.as_mut() {
            bbox.x0 *= scale_x;
            bbox.x1 *= scale_x;
            bbox.y0 *= scale_y;
            bbox.y1 *= scale_y;
        }
    }
}

/// Scale the elements a whole-document OCR run assembled from raster-pixel paragraphs into page
/// points (#4347). `page_scale` returns `None` for a page whose boxes are already in points.
/// Table elements are skipped: their boxes come from the page's tables, placed in points earlier.
#[cfg(pdf_ocr)]
pub(super) fn scale_assembled_ocr_bboxes(
    doc: &mut crate::types::internal::InternalDocument,
    page_scale: impl Fn(u32) -> Option<(f64, f64)>,
) {
    for element in &mut doc.elements {
        if matches!(element.kind, crate::types::internal::ElementKind::Table { .. }) {
            continue;
        }
        if let Some((scale_x, scale_y)) = element.page.and_then(&page_scale)
            && let Some(bbox) = element.bbox.as_mut()
        {
            bbox.x0 *= scale_x;
            bbox.x1 *= scale_x;
            bbox.y0 *= scale_y;
            bbox.y1 *= scale_y;
        }
    }
}

/// Points per raster pixel, per axis, for `page` of a whole-document OCR run (#4347); `None` when
/// the page's boxes need no scaling. That is a page whose structured OCR document is already in
/// points (`in_points`), a page outside the run, one with no recorded raster, one with an empty
/// raster or one whose page size in points is unknown. `page_size_pt` returns the width and
/// height in points of the zero-based page index, or `None` when no page frame is available.
#[cfg(pdf_ocr)]
pub(super) fn assembled_page_scale(
    page: u32,
    in_points: bool,
    page_index_offset: usize,
    rasters: &[Option<(u32, u32)>],
    page_size_pt: impl FnOnce(usize) -> Option<(f32, f32)>,
) -> Option<(f64, f64)> {
    if in_points {
        return None;
    }
    let index = (page as usize).checked_sub(page_index_offset + 1)?;
    let (width_px, height_px) = rasters.get(index).copied().flatten()?;
    if width_px == 0 || height_px == 0 {
        return None;
    }
    let (width_pt, height_pt) = page_size_pt(index)?;
    if !(width_pt.is_finite() && height_pt.is_finite() && width_pt > 0.0 && height_pt > 0.0) {
        return None;
    }
    Some((
        f64::from(width_pt) / f64::from(width_px),
        f64::from(height_pt) / f64::from(height_px),
    ))
}

#[cfg(pdf_ocr)]
fn flip_document_bboxes_to_bottom_left(doc: &mut crate::types::internal::InternalDocument, height: f64) {
    for element in &mut doc.elements {
        if let Some(bbox) = element.bbox.as_mut() {
            flip_bbox_to_bottom_left(bbox, height);
        }
    }
    crate::types::internal::table_grid::transform_retained_grid_bboxes(doc, &[] as &[crate::types::Table], |bbox| {
        flip_bbox_to_bottom_left(bbox, height)
    });
}

#[cfg(pdf_ocr)]
fn rescale_document_bboxes(
    doc: &mut crate::types::internal::InternalDocument,
    scale_x: f64,
    scale_y: f64,
    tables: &[crate::types::Table],
) {
    let scale = |bbox: &mut crate::types::BoundingBox| {
        bbox.x0 *= scale_x;
        bbox.x1 *= scale_x;
        bbox.y0 *= scale_y;
        bbox.y1 *= scale_y;
    };
    for bbox in doc.elements.iter_mut().filter_map(|element| element.bbox.as_mut()) {
        scale(bbox);
    }
    crate::types::internal::table_grid::transform_retained_grid_bboxes(doc, tables, scale);
}

#[cfg(pdf_ocr)]
fn flip_bbox_to_bottom_left(bbox: &mut crate::types::BoundingBox, height: f64) {
    let top = bbox.y0;
    bbox.y0 = height - bbox.y1;
    bbox.y1 = height - top;
}

/// Undo a single quarter-turn on one point, mapping a backend's post-auto-rotate
/// pixel space back to the pre-rotation raster it was actually given.
///
/// `processed_width`/`processed_height` are the dimensions of the space `(x, y)`
/// is currently in (i.e. the auto-rotated image the backend ran detection on).
#[cfg(pdf_ocr)]
pub(super) fn undo_auto_rotate_point(
    x: f64,
    y: f64,
    correction_degrees: u16,
    processed_width: f64,
    processed_height: f64,
) -> (f64, f64) {
    match correction_degrees {
        90 => (y, processed_width - x),
        180 => (processed_width - x, processed_height - y),
        270 => (processed_height - y, x),
        _ => (x, y),
    }
}
/// Undo an OCR backend's `auto_rotate` orientation correction on a structured
/// document's element bboxes, mapping them back from the rotated image the
/// backend actually OCR'd to the raster its caller rendered and will rescale
/// (#633).
///
/// Some backends (currently PaddleOCR, see
/// `paddle_ocr::backend::rotate_for_detected_orientation`) detect a scanned
/// page's orientation and rotate their input image before OCR when
/// `OcrConfig::auto_rotate` is set, recording the applied correction in the native read receipt.
/// Legacy backends describe the same frame through the result metadata
/// (`ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY` /
/// `OCR_ORIENTATION_DEGREES_METADATA_KEY` /
/// `OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY` / `..._HEIGHT_...`). Their
/// `ocr_internal_document` bboxes are built directly from that rotated raster
/// and are never mapped back — every other caller of this document assumes
/// bboxes are in the raster the backend actually read (which
/// `rescale_ocr_bboxes_to_page_points`'s callers resolve via
/// [`resolved_ocr_layout_dimensions`]), which after a 90/270 correction has
/// different — swapped — dimensions than the rotated one the bboxes are
/// actually in. Left uncorrected, the pixel->point rescale divides by the wrong
/// axis and both position and reading order come out wrong.
///
/// A no-op when the backend didn't auto-rotate (the metadata key is absent),
/// which covers every backend and the overwhelmingly common `auto_rotate: false`
/// default.
#[cfg(pdf_ocr)]
pub(super) fn undo_auto_rotate_document_bboxes(
    doc: &mut crate::types::internal::InternalDocument,
    read: &crate::types::ExtractedDocument,
    render_width: u32,
    render_height: u32,
) {
    let Some(correction_degrees) = selected_backend_correction_degrees(read) else {
        return;
    };
    if correction_degrees == 0 {
        return;
    }
    // Prefer the backend's own reported processed-image size; fall back to the
    // swap a lossless quarter-turn of the original raster implies, in case a
    // future backend sets `auto_rotated` without the paired width/height keys.
    let reported_dimensions = match read.ocr_read_receipt {
        Some(_) => {
            let Some((width, height)) = page_read_dimensions(read) else {
                return;
            };
            Some((u64::from(width), u64::from(height)))
        }
        None => {
            let (width, height) = crate::ocr_receipt::processed_size_values(&read.metadata);
            width
                .and_then(serde_json::Value::as_u64)
                .zip(height.and_then(serde_json::Value::as_u64))
        }
    };
    let (processed_width, processed_height) = match reported_dimensions {
        Some((width, height)) => (width as f64, height as f64),
        None if matches!(correction_degrees, 90 | 270) => (f64::from(render_height), f64::from(render_width)),
        None => (f64::from(render_width), f64::from(render_height)),
    };
    // The word boxes are fractions of the processed image: a corrected rotation leaves them in the wrong frame. ~keep
    doc.ocr_word_lines.clear();
    for element in &mut doc.elements {
        let Some(bbox) = element.bbox.as_mut() else {
            continue;
        };
        let (x0, y0) = undo_auto_rotate_point(bbox.x0, bbox.y0, correction_degrees, processed_width, processed_height);
        let (x1, y1) = undo_auto_rotate_point(bbox.x1, bbox.y1, correction_degrees, processed_width, processed_height);
        bbox.x0 = x0.min(x1);
        bbox.x1 = x0.max(x1);
        bbox.y0 = y0.min(y1);
        bbox.y1 = y0.max(y1);
    }
}

/// Build the per-page structured document for the single-backend mixed OCR route,
/// carrying the backend's tables and OCR elements instead of dropping them (#60).
///
/// Returns `None` when the backend produced no structure. If a rotated read has no usable
/// dimensions, the structure is retained without coordinates.
///
/// `image_width_px`/`image_height_px` are the rendered page raster's pixel
/// dimensions and `page_width_pt`/`page_height_pt` are the PDF page's own MediaBox
/// size in points; together they let every OCR bbox be rescaled into the page's
/// coordinate space before assembly (#1423).
///
/// Returns the assembled document alongside the bare, unclassified paragraphs
/// [`assemble_mixed_ocr_page_document`] built it from -- see that function's doc
/// comment.
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
#[expect(
    clippy::too_many_arguments,
    reason = "six of the eight are one page's geometry (pixel size, page box, margins); grouping \
              them into a struct is the better shape but would touch all call sites, so it is \
              deliberately left as follow-up rather than bundled into a lint fix"
)]
pub(super) fn build_mixed_ocr_page_document(
    result: &mut crate::types::ExtractedDocument,
    public_ocr_config: &crate::core::config::OcrConfig,
    page_number: u32,
    image_width_px: u32,
    image_height_px: u32,
    page_width_pt: f32,
    page_height_pt: f32,
    margins: crate::pdf::native::text::PageMarginFractions,
) -> Option<(
    crate::types::internal::InternalDocument,
    Vec<crate::pdf::structure::types::PdfParagraph>,
)> {
    build_mixed_ocr_page_document_in_page_box(
        result,
        public_ocr_config,
        page_number,
        image_width_px,
        image_height_px,
        PageBoxPt::from_size((page_width_pt, page_height_pt)),
        margins,
    )
}

#[cfg(pdf_ocr)]
pub(super) fn build_mixed_ocr_page_document_in_page_box(
    result: &mut crate::types::ExtractedDocument,
    public_ocr_config: &crate::core::config::OcrConfig,
    page_number: u32,
    image_width_px: u32,
    image_height_px: u32,
    page_box: PageBoxPt,
    margins: crate::pdf::native::text::PageMarginFractions,
) -> Option<(
    crate::types::internal::InternalDocument,
    Vec<crate::pdf::structure::types::PdfParagraph>,
)> {
    let page_height_pt = page_box.height();
    // A parsed page document (VLM or candle Markdown) holds the page's tables only there, with any
    // boxes in the processed image's pixels. Carry them as the backend's tables, so the rotation undo
    // and the conversion to bottom-left page points below reach them; they go back into the page
    // document with the converted boxes (GH#1895, #3493). ~keep
    if result.tables.is_empty()
        && let Some(document) = result
            .ocr_internal_document
            .as_mut()
            .filter(|document| crate::extraction::derive::is_adopted_ocr_document(document))
    {
        result.tables = std::mem::take(&mut document.tables)
            .into_iter()
            .map(std::sync::Arc::new)
            .collect();
    }
    if !super::pipeline::undo_backend_raster_correction(result, image_width_px, image_height_px) {
        super::pipeline::discard_unplaced_ocr_geometry(result);
    }
    let mut backend_tables = crate::types::tables::into_owned_tables(std::mem::take(&mut result.tables));
    let mut raw_backend_elements = std::mem::take(&mut result.ocr_elements);
    let (element_layout_width, element_layout_height) =
        resolved_ocr_layout_dimensions(&result.metadata, image_width_px, image_height_px);
    let (backend_elements, element_margin_outcome) = public_ocr_elements_for_pdf_page(
        &mut raw_backend_elements,
        public_ocr_config,
        page_number,
        element_layout_height,
        margins,
    );
    let has_structure = crate::extraction::derive::has_ocr_structure(result);
    let mut doc = match result.ocr_internal_document.take() {
        Some(doc) => doc,
        None if backend_tables.is_empty() && backend_elements.is_empty() => return None,
        None => flat_ocr_page_document(&result.content),
    };
    undo_auto_rotate_document_bboxes(&mut doc, result, image_width_px, image_height_px);
    // ~keep The pixel frame is the backend's PROCESSED image, not the page render: preprocessing
    // resamples a sub-300 dpi render up to `target_dpi` before recognition, so the boxes come back
    // in the resampled frame and dividing by the render's size makes them too large by exactly that
    // ratio -- a table on a 150 dpi render landed at twice its size, off the page (GH#1895). These
    // are the same dimensions `public_ocr_elements_for_pdf_page` above already resolves for the
    // element boxes, which is why elements were right and tables were not.
    rescale_ocr_bboxes_to_page_box(
        Some(&mut doc),
        &mut backend_tables,
        element_layout_width,
        element_layout_height,
        page_box,
    );
    attach_page_ocr_payload(&mut doc, backend_tables, Vec::new(), page_number);
    // `assemble_mixed_ocr_page_document`/`ocr_doc_to_paragraphs` still take the page
    // nearest point loses at most ~0.5pt, negligible next to the pixel-vs-point unit
    // bug this rescale fixes.
    let page_height_rounded_pt = page_height_pt.max(0.0).round() as u32;
    let geometry_points_per_pixel = mixed_route_geometry_points_per_pixel(page_height_pt, image_height_px);
    let (mut assembled, paragraphs, outcome) = assemble_mixed_ocr_page_document(
        doc,
        has_structure,
        page_number,
        page_height_rounded_pt,
        geometry_points_per_pixel,
        margins,
    );
    if outcome.removed {
        result.content = if has_structure {
            crate::rendering::render_plain(&assembled)
        } else {
            ocr_paragraphs_plain_text(&paragraphs)
        };
    }
    if (outcome.missing_geometry || (!has_structure && paragraphs.is_empty() && !result.content.trim().is_empty()))
        && (margins.top != 0.0 || margins.bottom != 0.0)
    {
        assembled
            .processing_warnings
            .push(ocr_margin_filter_capability_warning());
    }
    if element_margin_outcome.missing_geometry && !backend_elements.is_empty() {
        crate::core::diagnostics::push_warning_deduped(
            &mut assembled.processing_warnings,
            ocr_margin_filter_capability_warning(),
        );
    }
    attach_page_ocr_payload(&mut assembled, Vec::new(), backend_elements, page_number);
    // ~keep The frame is sourced from the same `resolved_ocr_layout_dimensions` call above
    // that decided where `backend_elements`' bboxes live, so the frame and the elements
    // cannot disagree by construction (GH#1645). Never fabricated: `resolved_ocr_layout_dimensions`
    // only falls back to the render raster when page-local processed metadata is absent or
    // invalid -- that fallback is still the raster the elements actually live in, not a
    // guess -- and a degenerate render raster (0x0) leaves both zero, so no frame is recorded.
    if element_layout_width != 0 && element_layout_height != 0 {
        assembled.ocr_coordinate_frame = Some(crate::types::OcrPageCoordinateFrame::new(
            page_number,
            element_layout_width,
            element_layout_height,
        ));
    }
    Some((assembled, paragraphs))
}
/// Convert one OCR formula bbox to PDF points.
///
/// Backends can rescale the page image before OCR; when the result metadata
/// carries the processed dimensions, those describe the bbox's pixel space
/// and take precedence over the rendered dimensions.
#[cfg(pdf_ocr)]
pub(super) fn formula_bbox_to_page_points(
    formula: &mut crate::types::Formula,
    doc: &xberg_native_pdf::PdfDocument,
    page_idx: usize,
    metadata: Option<&crate::types::Metadata>,
    rendered_w: u32,
    rendered_h: u32,
) {
    if let Some(bbox) = formula.bbox {
        let (px_w, px_h) = metadata
            .and_then(processed_ocr_layout_dimensions)
            .unwrap_or((rendered_w, rendered_h));
        let page_box = PageBoxPt::from_pdf(doc, page_idx);
        formula.bbox = Some(page_box.pixel_bbox_to_page_points(bbox, px_w, px_h));
    }
}
/// Place table elements at their converted table rectangles, falling back to a
/// top-left to bottom-left flip when no table rectangle is available.
///
/// `crate::pdf::structure::assembly::push_table_element` copies `Table::bounding_box`
/// verbatim onto the table's element, so on the pipeline route that element inherits the
/// table's raw top-left pixel rect while every paragraph element around it was already
/// flipped (in pixel space) by `ocr_doc_to_paragraphs`. Once
/// [`rescale_ocr_bboxes_to_page_points`] has put both in points, only the table elements
/// still need the flip the single-backend route gives them before assembly.
#[cfg(pdf_ocr)]
pub(super) fn flip_table_element_bboxes_to_bottom_left(
    doc: &mut crate::types::internal::InternalDocument,
    tables: &[crate::types::Table],
    page_height_pt: f32,
) {
    let page_height_pt = f64::from(page_height_pt);
    for element in &mut doc.elements {
        let crate::types::internal::ElementKind::Table { table_index } = element.kind else {
            continue;
        };
        // Public OCR elements may already be bottom-left; the converted table is authoritative. ~keep
        if let Some(bbox) = tables.get(table_index as usize).and_then(|table| table.bounding_box) {
            element.bbox = Some(bbox);
        } else if let Some(bbox) = element.bbox.as_mut() {
            flip_bbox_to_bottom_left(bbox, page_height_pt);
        }
    }
}
/// Build the per-page structured document for the multi-stage pipeline / `vlm_fallback`
/// route, converting its pixel-space bboxes into the PDF page's point space (#1423).
///
/// The single-backend route's [`build_mixed_ocr_page_document`] cannot be reused as a
/// shared choke point: it takes the backend's *raw* OCR document and rescales it before
/// running assembly, whereas `run_ocr_pipeline` returns a document `extract_with_ocr` has
/// already assembled — its element bboxes carry the top-left -> bottom-left flip applied
/// with the *raster's* pixel height, so re-assembling it here would flip them a second
/// time. Only the pixel -> point scale is missing, which is exactly what
/// [`rescale_ocr_bboxes_to_page_points`] applies to document elements (tables, whose
/// bboxes are raw top-left pixel rects on this route too, still get the full
/// scale-and-flip).
///
/// `raster_size_px` is the rendered page image this route OCR'd; `page_size_pt` is the
/// page's own MediaBox size in points.
#[cfg(all(test, feature = "ocr"))]
pub(super) fn build_pipeline_ocr_page_document(
    doc: Option<crate::types::internal::InternalDocument>,
    tables: Vec<crate::types::Table>,
    elements: Vec<crate::types::OcrElement>,
    page_text: &str,
    page_number: u32,
    raster_size_px: (u32, u32),
    page_size_pt: (f32, f32),
) -> Option<crate::types::internal::InternalDocument> {
    build_pipeline_ocr_page_document_in_page_box(
        doc,
        tables,
        elements,
        page_text,
        page_number,
        raster_size_px,
        PageBoxPt::from_size(page_size_pt),
    )
}

#[cfg(pdf_ocr)]
pub(super) fn build_pipeline_ocr_page_document_in_page_box(
    doc: Option<crate::types::internal::InternalDocument>,
    mut tables: Vec<crate::types::Table>,
    elements: Vec<crate::types::OcrElement>,
    page_text: &str,
    page_number: u32,
    raster_size_px: (u32, u32),
    page_box: PageBoxPt,
) -> Option<crate::types::internal::InternalDocument> {
    if doc.is_none() && tables.is_empty() && elements.is_empty() {
        return None;
    }
    let mut doc = doc.unwrap_or_else(|| flat_ocr_page_document(page_text));
    let (raster_width_px, raster_height_px) = raster_size_px;
    let page_height_pt = page_box.height();

    // Tables already folded into the assembled document are a separate allocation from
    // the `tables` returned alongside it, so each is converted exactly once.
    let mut assembled_tables = std::mem::take(&mut doc.tables);
    rescale_ocr_bboxes_to_page_box(
        Some(&mut doc),
        &mut assembled_tables,
        raster_width_px,
        raster_height_px,
        page_box,
    );
    if raster_width_px != 0 && raster_height_px != 0 {
        flip_table_element_bboxes_to_bottom_left(&mut doc, &assembled_tables, page_height_pt);
    }
    doc.tables = assembled_tables;
    rescale_ocr_bboxes_to_page_box(None, &mut tables, raster_width_px, raster_height_px, page_box);

    attach_page_ocr_payload(&mut doc, tables, elements, page_number);
    // ~keep Unlike `build_mixed_ocr_page_document`, this route has no page-local processed-
    // image metadata to resolve against: `doc`'s OCR elements are in `raster_size_px` pixel
    // space at this point (see this function's doc comment), so the raster IS the frame
    // (GH#1645). Never fabricated: skipped entirely when the raster is degenerate (0x0).
    if raster_width_px != 0 && raster_height_px != 0 {
        doc.ocr_coordinate_frame = Some(crate::types::OcrPageCoordinateFrame::new(
            page_number,
            raster_width_px,
            raster_height_px,
        ));
    }
    normalize_mixed_ocr_document_page(&mut doc, page_number);
    Some(doc)
}

/// Wraps a single OCR backend in a one-stage [`crate::core::config::OcrPipelineConfig`] so
/// [`extract_mixed_ocr_native`] can route it through [`run_ocr_pipeline_for_page`] --
/// the only per-page entry point that threads `layout_detections` down into
/// [`extract_with_ocr_for_page`]'s pixel-space layout classification -- instead of this
/// route's own raw `backend.process_image_owned` fast path, which never accepted layout
/// detections at all (#665: `--layout` alone produced byte-identical mixed-route output).
/// Mirrors the `classical_stage` construction in [`crate::core::config::ocr::OcrConfig::effective_pipeline`],
/// except that it keeps the configured `vlm_config`, which the runner copies over the OCR config.
///
/// Only used when this call actually has layout detections to offer (see
/// `layout_detections_for_mixed` in [`extract_mixed_ocr_native`]); the plain single-backend
/// fast path is untouched when layout is off, so non-layout mixed-route output stays
/// byte-identical.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "layout-detection"))]
pub(super) fn single_stage_pipeline_for_layout(
    ocr_config: &crate::core::config::OcrConfig,
) -> crate::core::config::OcrPipelineConfig {
    crate::core::config::OcrPipelineConfig {
        stages: vec![crate::core::config::OcrPipelineStage {
            backend: ocr_config.backend.clone(),
            priority: 100,
            language: if crate::ocr_language::is_default_language(&ocr_config.language) {
                None
            } else {
                Some(ocr_config.language.clone())
            },
            preprocessing: None,
            tesseract_config: ocr_config.tesseract_config.clone(),
            paddle_ocr_settings: None,
            vlm_config: ocr_config.vlm_config.clone(),
            backend_options: ocr_config.backend_options.clone(),
        }],
        quality_thresholds: ocr_config.effective_thresholds(),
    }
}

/// Looks up one document-wide 0-based page's own layout detection out of the whole-document
/// pass [`extract_mixed_ocr_native`] runs (#665).
///
/// Performs no coordinate transform: `detections` is exactly what
/// `layout_runner::run_layout_for_ocr` produced (pixel space, at the resolution its own
/// per-page render used), and this function returns that same value unchanged for whichever
/// page it belongs to. The rescale to this page's *own* OCR raster
/// (`scale_detection_to_dimensions` / `scale_detection_to_ocr_coordinates`) and, later, to PDF
/// points (`rescale_ocr_bboxes_to_page_points` inside `build_pipeline_ocr_page_document`) both
/// happen downstream, inside `extract_with_ocr_for_page` -- not here. Keeping this lookup a
/// pure index (rather than folding a rescale into it) means a page-alignment bug here shows up
/// as a wrong page's detection landing on the wrong page, not as a subtly-wrong coordinate on
/// the right one.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "layout-detection"))]
pub(super) fn detection_for_mixed_route_page(
    detections: Option<&[crate::layout::DetectionResult]>,
    page_idx: usize,
) -> Option<&crate::layout::DetectionResult> {
    detections.and_then(|detections| detections.get(page_idx))
}
/// Merge per-page OCR text into the native text, replacing each OCR'd page's
/// byte range in place.
///
/// Boundaries are processed in reverse byte order so earlier offsets stay valid
/// after each replacement. An OCR entry that is empty (or whitespace-only) is
/// skipped rather than applied: an empty OCR result must never overwrite a page's
/// native text, or a page whose backend produced nothing would silently lose its
/// already-extracted content.
// Gated to `ocr` rather than `any(ocr, ocr-pipeline)` to match its only
// callers in the `#[cfg(all(test, feature = "ocr"))]` test module. ~keep
#[cfg(all(test, feature = "ocr"))]
pub(crate) fn merge_ocr_pages_into_native(
    native_text: &str,
    boundaries: &[crate::types::PageBoundary],
    ocr_results: &ahash::AHashMap<u32, String>,
) -> String {
    let accepted = accepted_ocr_page_replacements(
        native_text,
        boundaries,
        ocr_results,
        &OcrQualityThresholds::default(),
        |_| true,
    );
    apply_ocr_page_replacements(native_text, boundaries, &accepted)
}
/// Whether the OCR text of a page would discard most of a healthy native text layer, as the
/// alnum count the page held and the count OCR read. With `judge_marked_pages`, a page with
/// lost-glyph markers is judged on its readable text, and each lost glyph is a character the page
/// holds and the readable text lacks, so the page is judged against what it held, not against what
/// survived. Without it, the markers count as the garble they are, so a marked page is judged as
/// before the markers were kept: a pipeline the user configured keeps its replacement. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(super) fn destructive_ocr_information_loss(
    native_page: &str,
    ocr_text: &str,
    thresholds: &OcrQualityThresholds,
    judge_marked_pages: bool,
) -> Option<(usize, usize)> {
    let (readable, lost_glyphs) = if judge_marked_pages {
        let lost = native_page
            .matches(super::super::unmapped_glyphs::is_lost_glyph)
            .count();
        (super::super::unmapped_glyphs::readable_text(native_page), lost)
    } else {
        (std::borrow::Cow::Borrowed(native_page), 0)
    };
    let mut native_decision = evaluate_native_text_for_ocr(&readable, Some(1), thresholds);
    let mut fragmentation_only = false;
    if native_decision.fallback {
        // A page that fails only on its share of one- and two-letter words, as labels drawn one
        // letter at a time do, holds readable text: the retention limit judges it. ~keep
        let without_fragmentation = OcrQualityThresholds {
            critical_fragmented_word_ratio: f64::INFINITY,
            ..thresholds.clone()
        };
        native_decision = evaluate_native_text_for_ocr(&readable, Some(1), &without_fragmentation);
        if native_decision.fallback {
            return None;
        }
        fragmentation_only = true;
    }

    let page_alnum = if fragmentation_only {
        // A layer mapped to a script the OCR text does not contain (Khmer glyphs mapped over
        // English ones) is not text OCR could have kept, so only the characters of the scripts
        // OCR read count as what the page held. ~keep
        alnum_in_scripts_of(&readable, ocr_text)
    } else {
        native_decision.stats.alnum
    }
    .saturating_add(lost_glyphs);
    let ocr_stats = NativeTextStats::compute(ocr_text, thresholds);
    let retained_ratio = ocr_stats.alnum as f64 / page_alnum.max(1) as f64;
    (retained_ratio < MIN_OCR_NATIVE_ALNUM_RETENTION_RATIO).then_some((page_alnum, ocr_stats.alnum))
}
/// Unicode blocks of 256 code points stand in for scripts: Latin and its supplements fill the
/// first block, Khmer and its symbols the 0x17 one. ~keep
#[cfg(feature = "ocr-pipeline")]
fn script_block(ch: char) -> u32 {
    u32::from(ch) >> 8
}
/// The alphanumerics of `text` that are in a script `reference` also holds.
#[cfg(feature = "ocr-pipeline")]
fn alnum_in_scripts_of(text: &str, reference: &str) -> usize {
    let blocks: std::collections::HashSet<u32> = reference
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .map(script_block)
        .collect();
    text.chars()
        .filter(|ch| ch.is_alphanumeric() && blocks.contains(&script_block(*ch)))
        .count()
}
#[cfg(feature = "ocr-pipeline")]
pub(crate) fn valid_page_boundary(native_text: &str, boundary: &crate::types::PageBoundary) -> bool {
    boundary.page_number > 0 && native_text.get(boundary.byte_start..boundary.byte_end).is_some()
}
/// Keep only OCR results that can be applied consistently to every mixed-output
/// representation: non-empty text with a matching, valid UTF-8 page boundary.
/// `judge_marked_page` says per page whether `destructive_ocr_information_loss` judges a marked
/// page on its readable text: only a page the run may keep native (automatic mode, no configured
/// pipeline, no hidden-layer probe) and whose native text the same page's ink corroborates. A
/// page it refuses is judged as before the markers were kept. ~keep
#[cfg(all(test, feature = "ocr-pipeline"))]
pub(super) fn accepted_ocr_page_replacements(
    native_text: &str,
    boundaries: &[crate::types::PageBoundary],
    ocr_results: &ahash::AHashMap<u32, String>,
    thresholds: &OcrQualityThresholds,
    judge_marked_page: impl Fn(u32) -> bool,
) -> ahash::AHashMap<u32, String> {
    accepted_ocr_page_replacements_with_covered(
        native_text,
        boundaries,
        ocr_results,
        thresholds,
        judge_marked_page,
        |_| false,
        |_| false,
    )
}

/// The accepted OCR page replacements, with `covered_native_page` naming pages whose painted
/// native text is mostly hidden by later paint: the visible OCR read replaces such a layer
/// regardless of how much covered text it would drop. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(super) fn accepted_ocr_page_replacements_with_covered(
    native_text: &str,
    boundaries: &[crate::types::PageBoundary],
    ocr_results: &ahash::AHashMap<u32, String>,
    thresholds: &OcrQualityThresholds,
    judge_marked_page: impl Fn(u32) -> bool,
    mut covered_native_page: impl FnMut(u32) -> bool,
    defer_visible_margin_retention: impl Fn(u32) -> bool,
) -> ahash::AHashMap<u32, String> {
    let mut page_counts = std::collections::HashMap::new();
    for boundary in boundaries {
        *page_counts.entry(boundary.page_number).or_insert(0usize) += 1;
    }

    let mut valid_boundaries: Vec<&crate::types::PageBoundary> = boundaries
        .iter()
        .filter(|boundary| {
            page_counts.get(&boundary.page_number) == Some(&1) && valid_page_boundary(native_text, boundary)
        })
        .collect();
    valid_boundaries.sort_unstable_by_key(|boundary| (boundary.byte_start, boundary.byte_end));

    let mut overlapping_pages = std::collections::HashSet::new();
    let mut active: Option<&crate::types::PageBoundary> = None;
    for boundary in &valid_boundaries {
        if let Some(previous) = active
            && boundary.byte_start < previous.byte_end
        {
            overlapping_pages.insert(previous.page_number);
            overlapping_pages.insert(boundary.page_number);
        }
        if active.is_none_or(|previous| boundary.byte_end > previous.byte_end) {
            active = Some(boundary);
        }
    }

    let valid_page_ranges: std::collections::HashMap<u32, (usize, usize)> = valid_boundaries
        .into_iter()
        .filter(|boundary| !overlapping_pages.contains(&boundary.page_number))
        .map(|boundary| (boundary.page_number, (boundary.byte_start, boundary.byte_end)))
        .collect();

    for (&page, text) in ocr_results {
        if !text.trim().is_empty() && !valid_page_ranges.contains_key(&page) {
            tracing::warn!(
                page,
                "rejecting mixed OCR page without one valid, non-overlapping text boundary"
            );
        }
    }

    // An accepted replacement OVERWRITES the page's native byte range, so a page whose
    // OCR came back effectively empty must not be accepted: doing so deletes whatever the
    // native text layer had and makes the OCR run return *less* than not running it at all.
    // `!text.trim().is_empty()` is too weak a bar -- a single stray character cleared it,
    // which is exactly what a blank/failed page render produces. Use the same blank
    // threshold the rest of the crate uses so one definition governs both. ~keep
    ocr_results
        .iter()
        .filter(|(page, text)| {
            let Some(&(byte_start, byte_end)) = valid_page_ranges.get(page) else {
                return false;
            };
            if crate::extraction::blank_detection::is_page_text_blank(text) {
                tracing::warn!(
                    page = **page,
                    chars = text.trim().chars().count(),
                    "rejecting mixed OCR page whose OCR output is blank; keeping native text for this page"
                );
                return false;
            }
            if defer_visible_margin_retention(**page) {
                return true;
            }
            let native_page = &native_text[byte_start..byte_end];
            let loss = destructive_ocr_information_loss(native_page, text, thresholds, judge_marked_page(**page));
            if let Some((native_alnum, ocr_alnum)) = loss {
                if covered_native_page(**page) {
                    tracing::debug!(
                        page = **page,
                        native_alnum,
                        ocr_alnum,
                        "replacing a covered native text layer with the visible OCR read"
                    );
                    return true;
                }
                tracing::warn!(
                    page = **page,
                    native_alnum,
                    ocr_alnum,
                    "rejecting mixed OCR page that would discard most of a healthy native text layer"
                );
                return false;
            }
            true
        })
        .map(|(&page, text)| (page, text.clone()))
        .collect()
}
#[cfg(feature = "ocr-pipeline")]
pub(in crate::extractors::pdf) fn apply_ocr_page_replacements(
    native_text: &str,
    boundaries: &[crate::types::PageBoundary],
    accepted: &ahash::AHashMap<u32, String>,
) -> String {
    let mut result = native_text.to_string();

    let mut sorted_boundaries: Vec<&crate::types::PageBoundary> = boundaries
        .iter()
        .filter(|boundary| accepted.contains_key(&boundary.page_number))
        .collect();
    sorted_boundaries.sort_unstable_by_key(|boundary| std::cmp::Reverse((boundary.byte_start, boundary.page_number)));

    for boundary in sorted_boundaries {
        if let Some(ocr_text) = accepted.get(&boundary.page_number) {
            result.replace_range(boundary.byte_start..boundary.byte_end, ocr_text);
        }
    }

    result
}
/// Re-map page boundaries onto the text produced by `apply_ocr_page_replacements`.
///
/// Replacing a page's byte range with OCR text of a different length shifts every
/// later offset, so the input boundaries describe the NATIVE text and are wrong for
/// the merged result. Without this, anything downstream that maps a byte offset back
/// to a page number -- including page tagging on the flat-document path -- either
/// mis-attributes content or has to give up and emit no pages at all. Walks forward
/// accumulating the per-page delta; unreplaced pages simply shift by the running
/// total, so gaps between boundaries are preserved. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(crate) fn boundaries_after_replacements(
    boundaries: &[crate::types::PageBoundary],
    accepted: &ahash::AHashMap<u32, String>,
) -> Vec<crate::types::PageBoundary> {
    let mut adjusted: Vec<crate::types::PageBoundary> = boundaries.to_vec();
    adjusted.sort_by_key(|boundary| boundary.byte_start);

    let mut delta: isize = 0;
    for boundary in &mut adjusted {
        let original_start = boundary.byte_start;
        let original_end = boundary.byte_end;
        boundary.byte_start = original_start.saturating_add_signed(delta);
        if let Some(ocr_text) = accepted.get(&boundary.page_number) {
            let old_len = original_end.saturating_sub(original_start);
            delta += ocr_text.len() as isize - old_len as isize;
        }
        boundary.byte_end = original_end.saturating_add_signed(delta);
    }

    adjusted
}
/// Replace native text-flow elements on OCR'd pages while preserving the
/// structured document's tables, images, and reading-order position.
///
/// PDF list markers do not carry page numbers, so page ownership is inferred
/// from balanced container spans before filtering. Page breaks are rebuilt
/// from the resulting page sequence, and relationships are remapped to the
/// final element indices (or dropped when either indexed endpoint was removed).
#[cfg(feature = "ocr-pipeline")]
pub(crate) fn merge_ocr_pages_into_internal_document(
    doc: &mut crate::types::internal::InternalDocument,
    ocr_results: &ahash::AHashMap<u32, String>,
) {
    merge_structured_ocr_pages_into_internal_document(doc, ocr_results, &ahash::AHashMap::new());
}
#[cfg(feature = "ocr-pipeline")]
pub(crate) fn merge_structured_ocr_pages_into_internal_document(
    doc: &mut crate::types::internal::InternalDocument,
    ocr_results: &ahash::AHashMap<u32, String>,
    structured_pages: &ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
) {
    merge_ocr_page_documents(doc, ocr_results, structured_pages, false);
}

#[cfg(feature = "ocr-pipeline")]
fn merge_ocr_page_documents(
    doc: &mut crate::types::internal::InternalDocument,
    ocr_results: &ahash::AHashMap<u32, String>,
    structured_pages: &ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
    keep_structured_without_text: bool,
) {
    let replacements: std::collections::BTreeMap<u32, &str> = ocr_results
        .iter()
        .filter_map(|(&page, text)| {
            (!text.trim().is_empty()
                || (keep_structured_without_text && structured_pages.get(&page).is_some_and(usable_ocr_page)))
            .then_some((page, text.as_str()))
        })
        .collect();
    if replacements.is_empty() {
        return;
    }

    merge_source_strip_frames(doc, ocr_results, structured_pages);
    let containers = analyze_container_markers(&doc.elements);
    let anchors = replacement_anchors(&doc.elements, &containers.inferred_pages, &replacements);
    // Assets carried by a per-page OCR document are re-indexed into the parent's
    // collections instead of being discarded. Discarding them used to force the
    // raw-text fallback in `append_ocr_replacements`, which dropped every table the
    // OCR'd page produced (#57) and destroyed the asset-to-page association (#59).
    let mut assets = MergedOcrAssets::new(doc.tables.len() as u32, doc.images.len() as u32);
    let planned = plan_merged_elements(
        &doc.elements,
        &containers,
        &replacements,
        structured_pages,
        &anchors,
        &mut assets,
    );
    let (rebuilt, old_to_new, planned_to_new) = rebuild_planned_elements(planned, doc.elements.len());
    remap_relationships(&mut doc.relationships, &old_to_new, &rebuilt);
    remap_relationships(&mut assets.relationships, &planned_to_new, &rebuilt);
    doc.relationships.extend(assets.relationships);
    doc.elements = rebuilt;
    doc.tables.extend(assets.tables);
    doc.images.extend(assets.images);
    if !assets.ocr_elements.is_empty() {
        doc.prebuilt_ocr_elements
            .get_or_insert_with(Vec::new)
            .extend(assets.ocr_elements);
    }
    merge_page_segmentation_modes(doc, ocr_results, structured_pages);
}

#[cfg(feature = "ocr-pipeline")]
pub(crate) fn merge_page_segmentation_modes(
    doc: &mut crate::types::internal::InternalDocument,
    ocr_results: &ahash::AHashMap<u32, String>,
    structured_pages: &ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
) {
    let mut segmentation_modes = structured_pages
        .iter()
        .filter(|(page_number, _)| ocr_results.get(page_number).is_some_and(|text| !text.trim().is_empty()))
        .flat_map(|(_, page)| {
            page.metadata
                .additional
                .get(crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY)
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .cloned()
        })
        .collect::<Vec<_>>();
    segmentation_modes.sort_by_key(|entry| entry.get("page_number").and_then(serde_json::Value::as_u64));
    if !segmentation_modes.is_empty() {
        doc.metadata.additional.insert(
            std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY),
            serde_json::Value::Array(segmentation_modes),
        );
    }
}
/// Tables, images and OCR elements lifted out of per-page OCR documents and
/// re-indexed into the parent document's collections.
///
/// `table_base` / `image_base` are the parent's collection lengths before the
/// merge, so a page-local index `i` becomes `base + already_merged + i`.
#[cfg(feature = "ocr-pipeline")]
pub(super) struct MergedOcrAssets {
    pub(super) table_base: u32,
    pub(super) image_base: u32,
    pub(super) tables: Vec<crate::types::Table>,
    pub(super) images: Vec<crate::types::ExtractedImage>,
    pub(super) ocr_elements: Vec<crate::types::OcrElement>,
    relationships: Vec<crate::types::internal::Relationship>,
}
#[cfg(feature = "ocr-pipeline")]
impl MergedOcrAssets {
    fn new(table_base: u32, image_base: u32) -> Self {
        Self {
            table_base,
            image_base,
            tables: Vec::new(),
            images: Vec::new(),
            ocr_elements: Vec::new(),
            relationships: Vec::new(),
        }
    }

    fn next_table_index(&self) -> u32 {
        self.table_base + self.tables.len() as u32
    }

    fn next_image_index(&self) -> u32 {
        self.image_base + self.images.len() as u32
    }
}
#[cfg(feature = "ocr-pipeline")]
pub(super) struct PlannedOcrElement {
    pub(super) element: crate::types::internal::InternalElement,
    pub(super) old_index: Option<usize>,
    pub(super) page: Option<u32>,
}
#[cfg(feature = "ocr-pipeline")]
pub(super) fn replacement_anchors<'a>(
    elements: &[crate::types::internal::InternalElement],
    inferred_pages: &[Option<u32>],
    replacements: &std::collections::BTreeMap<u32, &'a str>,
) -> std::collections::BTreeMap<usize, Vec<(u32, &'a str)>> {
    let mut anchors = std::collections::BTreeMap::new();
    for (&page, &text) in replacements {
        let anchor = elements
            .iter()
            .enumerate()
            .find(|(index, element)| {
                inferred_pages[*index]
                    .or(element.page)
                    .is_some_and(|element_page| element_page >= page)
            })
            .map_or(elements.len(), |(index, _)| index);
        anchors.entry(anchor).or_insert_with(Vec::new).push((page, text));
    }
    anchors
}
#[cfg(feature = "ocr-pipeline")]
pub(super) fn plan_merged_elements(
    elements: &[crate::types::internal::InternalElement],
    containers: &ContainerMarkerAnalysis,
    replacements: &std::collections::BTreeMap<u32, &str>,
    structured_pages: &ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
    anchors: &std::collections::BTreeMap<usize, Vec<(u32, &str)>>,
    assets: &mut MergedOcrAssets,
) -> Vec<PlannedOcrElement> {
    use crate::types::internal::ElementKind;

    let mut planned = Vec::with_capacity(elements.len() + replacements.len());
    for (old_index, element) in elements.iter().enumerate() {
        append_ocr_replacements(&mut planned, anchors.get(&old_index), structured_pages, assets);
        if containers.drop_marker[old_index] {
            continue;
        }
        if matches!(element.kind, ElementKind::PageBreak) {
            continue;
        }
        let page = element.page.or(containers.inferred_pages[old_index]);
        let preserve_asset = matches!(element.kind, ElementKind::Image { .. });
        if !preserve_asset && page.is_some_and(|page| replacements.contains_key(&page)) {
            continue;
        }
        let mut element = element.clone();
        if matches!(element.kind, ElementKind::Image { .. })
            && page.is_some_and(|page| replacements.contains_key(&page))
        {
            element.suppress_image_ocr_rendering();
        }
        planned.push(PlannedOcrElement {
            element,
            old_index: Some(old_index),
            page,
        });
    }
    append_ocr_replacements(&mut planned, anchors.get(&elements.len()), structured_pages, assets);
    planned
}
#[cfg(feature = "ocr-pipeline")]
pub(super) fn append_ocr_replacements(
    planned: &mut Vec<PlannedOcrElement>,
    replacements: Option<&Vec<(u32, &str)>>,
    structured_pages: &ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
    assets: &mut MergedOcrAssets,
) {
    use crate::types::internal::{ElementKind, InternalElement};
    use crate::types::ocr_elements::OcrElementLevel;

    for &(page, text) in replacements.into_iter().flatten() {
        // Usability is decided before re-indexing so a rejected page never leaks its
        // tables/images into `assets`.
        let structured_page = structured_pages.get(&page).filter(|doc| usable_ocr_page(doc));
        if let Some(structured_page) = structured_page {
            let (elements, local_to_new) = reindex_structured_ocr_page(structured_page, page, assets);
            {
                let mut relationships = structured_page.relationships.clone();
                remap_relationships(&mut relationships, &local_to_new, &elements);
                let offset = planned.len() as u32;
                assets
                    .relationships
                    .extend(relationships.into_iter().map(|mut relationship| {
                        relationship.source += offset;
                        if let crate::types::internal::RelationshipTarget::Index(target) = &mut relationship.target {
                            *target += offset;
                        }
                        relationship
                    }));
            }
            planned.extend(elements.into_iter().map(|element| PlannedOcrElement {
                element,
                old_index: None,
                page: Some(page),
            }));
            continue;
        }
        // Backend text verbatim (see `flat_ocr_page_document`): normalize before splitting.
        let text = crate::extraction::transform::normalize_line_endings(text);
        for paragraph in text.split("\n\n").map(str::trim).filter(|text| !text.is_empty()) {
            let element = InternalElement::text(
                ElementKind::OcrText {
                    level: OcrElementLevel::Block,
                },
                paragraph,
                0,
            )
            .with_page(page);
            planned.push(PlannedOcrElement {
                element,
                old_index: None,
                page: Some(page),
            });
        }
    }
}
#[cfg(feature = "ocr-pipeline")]
fn usable_ocr_page(doc: &crate::types::internal::InternalDocument) -> bool {
    use crate::types::internal::ElementKind;

    !doc.tables.is_empty()
        || !doc.images.is_empty()
        || doc
            .elements
            .iter()
            .any(|element| !matches!(element.kind, ElementKind::PageBreak) && !element.text.trim().is_empty())
}

/// Move an OCR'd page's tables, images and OCR elements into the parent document's
/// collections and rewrite the page's element references to the new parent indices.
///
/// Page-local `Table { table_index }` / `Image { image_index }` references are only
/// meaningful against the page document's own collections, so they must be rebased
/// before the elements are spliced into the parent (#59). Assets the page document
/// carries but never references from its element list still get a reference emitted,
/// so a table produced by OCR cannot silently vanish (#57).
#[cfg(feature = "ocr-pipeline")]
pub(super) fn reindex_structured_ocr_page(
    page_doc: &crate::types::internal::InternalDocument,
    page: u32,
    assets: &mut MergedOcrAssets,
) -> (Vec<crate::types::internal::InternalElement>, Vec<Option<u32>>) {
    use crate::types::internal::{ElementKind, InternalElement};

    let table_base = assets.next_table_index();
    let image_base = assets.next_image_index();

    for table in &page_doc.tables {
        let mut table = table.clone();
        table.page_number = page;
        assets.tables.push(table);
    }
    for (local_index, image) in page_doc.images.iter().enumerate() {
        let mut image = image.clone();
        image.page_number = Some(page);
        image.image_index = image_base + local_index as u32;
        assets.images.push(image);
    }
    if let Some(page_ocr_elements) = page_doc.prebuilt_ocr_elements.as_ref() {
        assets
            .ocr_elements
            .extend(page_ocr_elements.iter().cloned().map(|mut element| {
                element.page_number = page;
                element
            }));
    }

    let mut referenced_tables = vec![false; page_doc.tables.len()];
    let mut referenced_images = vec![false; page_doc.images.len()];
    let mut elements = Vec::with_capacity(page_doc.elements.len());
    let mut local_to_new = vec![None; page_doc.elements.len()];
    #[cfg(feature = "pdf")]
    let mut rebased_layout_owners = ahash::AHashMap::new();
    for (local_index, element) in page_doc.elements.iter().enumerate() {
        if matches!(element.kind, ElementKind::PageBreak) {
            continue;
        }
        let mut element = element.clone();
        match element.kind {
            ElementKind::Table { table_index } => {
                let Some(referenced) = referenced_tables.get_mut(table_index as usize) else {
                    // Dangling page-local reference: the table it points at does not exist.
                    continue;
                };
                *referenced = true;
                element.kind = ElementKind::Table {
                    table_index: table_base + table_index,
                };
            }
            ElementKind::Image { image_index } => {
                let Some(referenced) = referenced_images.get_mut(image_index as usize) else {
                    continue;
                };
                *referenced = true;
                element.kind = ElementKind::Image {
                    image_index: image_base + image_index,
                };
            }
            _ => {}
        }
        #[cfg(feature = "pdf")]
        if let Some(note) = element.without_table_lines.as_mut() {
            for owner in &mut note.layout_tables {
                if owner.page_number != page {
                    *owner = rebased_layout_owners
                        .entry(std::sync::Arc::as_ptr(owner))
                        .or_insert_with(|| {
                            let mut table = (**owner).clone();
                            table.page_number = page;
                            std::sync::Arc::new(table)
                        })
                        .clone();
                }
            }
        }
        element.page = Some(page);
        local_to_new[local_index] = Some(elements.len() as u32);
        elements.push(element);
    }

    for (local_index, referenced) in referenced_tables.iter().enumerate() {
        if !*referenced {
            elements.push(
                InternalElement::text(
                    ElementKind::Table {
                        table_index: table_base + local_index as u32,
                    },
                    "",
                    0,
                )
                .with_page(page),
            );
        }
    }
    for (local_index, referenced) in referenced_images.iter().enumerate() {
        if !*referenced {
            elements.push(
                InternalElement::text(
                    ElementKind::Image {
                        image_index: image_base + local_index as u32,
                    },
                    "",
                    0,
                )
                .with_page(page),
            );
        }
    }

    (elements, local_to_new)
}
#[cfg(feature = "ocr-pipeline")]
pub(super) fn rebuild_planned_elements(
    planned: Vec<PlannedOcrElement>,
    old_len: usize,
) -> (
    Vec<crate::types::internal::InternalElement>,
    Vec<Option<u32>>,
    Vec<Option<u32>>,
) {
    use crate::types::internal::{ElementKind, InternalElement};

    let mut old_to_new = vec![None; old_len];
    let mut rebuilt = Vec::with_capacity(planned.len());
    let mut planned_to_new = Vec::with_capacity(planned.len());
    let mut previous_page = None;
    for planned_element in planned {
        if let (Some(previous), Some(current)) = (previous_page, planned_element.page)
            && previous != current
        {
            rebuilt.push(InternalElement::text(ElementKind::PageBreak, "", 0));
        }
        if let Some(page) = planned_element.page {
            previous_page = Some(page);
        }
        if let Some(old_index) = planned_element.old_index {
            old_to_new[old_index] = Some(rebuilt.len() as u32);
        }
        planned_to_new.push(Some(rebuilt.len() as u32));
        rebuilt.push(planned_element.element);
    }
    for (index, element) in rebuilt.iter_mut().enumerate() {
        *element = element.clone().with_index(index as u32);
    }
    (rebuilt, old_to_new, planned_to_new)
}
#[cfg(feature = "ocr-pipeline")]
pub(in crate::extractors::pdf) fn remap_relationships(
    relationships: &mut Vec<crate::types::internal::Relationship>,
    old_to_new: &[Option<u32>],
    rebuilt: &[crate::types::internal::InternalElement],
) {
    use crate::types::internal::RelationshipTarget;

    let retained_anchors: std::collections::HashSet<&str> =
        rebuilt.iter().filter_map(|element| element.anchor.as_deref()).collect();
    relationships.retain_mut(|relationship| {
        let Some(source) = old_to_new.get(relationship.source as usize).copied().flatten() else {
            return false;
        };
        relationship.source = source;
        match &mut relationship.target {
            RelationshipTarget::Index(target) => {
                let Some(remapped) = old_to_new.get(*target as usize).copied().flatten() else {
                    return false;
                };
                *target = remapped;
            }
            RelationshipTarget::Key(key) if !retained_anchors.contains(key.as_str()) => return false,
            RelationshipTarget::Key(_) => {}
        }
        true
    });
}
#[cfg(feature = "ocr-pipeline")]
pub(super) struct ContainerMarkerAnalysis {
    pub(super) inferred_pages: Vec<Option<u32>>,
    pub(super) drop_marker: Vec<bool>,
}
#[cfg(feature = "ocr-pipeline")]
pub(super) fn analyze_container_markers(
    elements: &[crate::types::internal::InternalElement],
) -> ContainerMarkerAnalysis {
    use crate::types::internal::ElementKind;

    fn matching_container(start: ElementKind, end: ElementKind) -> bool {
        matches!(
            (start, end),
            (ElementKind::ListStart { .. }, ElementKind::ListEnd)
                | (ElementKind::QuoteStart, ElementKind::QuoteEnd)
                | (ElementKind::GroupStart, ElementKind::GroupEnd)
        )
    }

    let mut analysis = ContainerMarkerAnalysis {
        inferred_pages: vec![None; elements.len()],
        drop_marker: vec![false; elements.len()],
    };
    let mut stack: Vec<(usize, ElementKind)> = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        if element.kind.is_container_start() {
            stack.push((index, element.kind));
            continue;
        }
        if !element.kind.is_container_end() {
            continue;
        }
        let Some(&(start_index, start_kind)) = stack.last() else {
            analysis.drop_marker[index] = true;
            continue;
        };
        if !matching_container(start_kind, element.kind) {
            analysis.drop_marker[index] = true;
            continue;
        }
        stack.pop();
        let pages: std::collections::HashSet<u32> = elements[start_index..=index]
            .iter()
            .filter_map(|element| element.page)
            .collect();
        if pages.len() == 1 {
            let page = pages.iter().next().copied();
            analysis.inferred_pages[start_index] = page;
            analysis.inferred_pages[index] = page;
        } else {
            analysis.drop_marker[start_index] = true;
            analysis.drop_marker[index] = true;
        }
    }
    for (start_index, _) in stack {
        analysis.drop_marker[start_index] = true;
    }
    analysis
}

// The OCR metadata keys come from `crate::ocr_metadata_keys`, which is ungated, rather
// than from `crate::ocr`: this PDF OCR path also compiles under `ocr-pipeline` (VLM OCR,
// e.g. the `binstall` CLI) or under `layout-detection` alone (layout without any OCR
// backend enabled), where the `ocr` module — gated on `ocr`/`ocr-wasm` — is absent. ~keep
// The render-space adapter needs this import only with layout detection; the shared resolver imports it locally.
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
use crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY;

#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub(super) fn valid_ocr_layout_dimension(value: &serde_json::Value) -> Option<u32> {
    let value = value.as_f64()?;
    if !value.is_finite() || value <= 0.0 || value > u32::MAX as f64 || value.fract() != 0.0 {
        return None;
    }
    Some(value as u32)
}

#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub(super) fn processed_ocr_layout_dimensions(metadata: &crate::types::Metadata) -> Option<(u32, u32)> {
    let (width, height) = crate::ocr_receipt::processed_size_values(metadata);
    width
        .and_then(valid_ocr_layout_dimension)
        .zip(height.and_then(valid_ocr_layout_dimension))
}

/// The selected read's processed raster. Legacy plugins still supply this through metadata.
#[cfg(feature = "ocr-pipeline")]
pub(super) fn page_read_dimensions(read: &crate::types::ExtractedDocument) -> Option<(u32, u32)> {
    match read.ocr_read_receipt {
        Some(receipt) => receipt
            .processed_size
            .filter(|&(width, height)| width > 0 && height > 0),
        None => processed_ocr_layout_dimensions(&read.metadata),
    }
}

/// Update both representations when a PDF transform moves geometry into another raster.
#[cfg(feature = "ocr-pipeline")]
pub(super) fn set_page_read_dimensions(read: &mut crate::types::ExtractedDocument, (width, height): (u32, u32)) {
    if let Some(receipt) = &mut read.ocr_read_receipt {
        receipt.processed_size = Some((width, height));
    }
    crate::ocr_receipt::set_processed_size(&mut read.metadata.additional, width, height);
}

// Defined exactly where it is called, which is not a single feature set. Three
// call sites, none of which subsumes the others:
//   * `extract_with_ocr_for_page`'s `layout-detection` branch, which additionally
//     requires `any(ocr, ocr-wasm)`;
//   * that same function's `not(layout-detection)` branch, which rides only on its own
//     `any(ocr, ocr-pipeline)` gate;
//   * the element-geometry call sites -- `build_mixed_ocr_page_document` here and the
//     `` public-element block in `extract_with_ocr_for_page` --
//     which need `pdf` and no OCR frontend at all.
// A plain `any(ocr, ocr-wasm)` left the `liter-llm` build (ocr-pipeline, no ocr, no
// layout-detection) calling a function that did not exist -- undetected since 2026-07-29
// because no CI leg built that combination until the xberg-cli feature legs began
// executing. Omitting the `pdf` arm broke `formula-recognition,pdf` (layout-detection +
// ocr-pipeline, no OCR backend) exactly the same way: the two element-geometry call sites
// stayed in while the definition compiled out. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) fn resolved_ocr_layout_dimensions(
    metadata: &crate::types::Metadata,
    render_width: u32,
    render_height: u32,
) -> (u32, u32) {
    processed_ocr_layout_dimensions(metadata).unwrap_or((render_width, render_height))
}
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
pub(super) fn scale_detection_to_dimensions(
    detection: &crate::layout::DetectionResult,
    target_width: u32,
    target_height: u32,
) -> crate::layout::DetectionResult {
    if detection.page_width == 0 || detection.page_height == 0 || target_width == 0 || target_height == 0 {
        return detection.clone();
    }

    let scale_x = target_width as f32 / detection.page_width as f32;
    let scale_y = target_height as f32 / detection.page_height as f32;
    let mut scaled = detection.clone();
    scaled.page_width = target_width;
    scaled.page_height = target_height;
    for region in &mut scaled.detections {
        region.bbox.x1 *= scale_x;
        region.bbox.y1 *= scale_y;
        region.bbox.x2 *= scale_x;
        region.bbox.y2 *= scale_y;
        if let Some(quad) = region.quad.as_mut() {
            for point in quad {
                point.x *= scale_x;
                point.y *= scale_y;
            }
        }
    }
    scaled
}
#[cfg(any(
    all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")),
    any(feature = "ocr", feature = "ocr-pipeline"),
))]
pub(super) fn resolved_ocr_correction_degrees(metadata: &crate::types::Metadata) -> Option<u16> {
    use crate::ocr_metadata_keys::{
        OCR_AUTO_ROTATED_METADATA_KEY, OCR_BACKEND_ROTATION_UNDONE_METADATA_KEY, OCR_ORIENTATION_DEGREES_METADATA_KEY,
    };
    if metadata
        .additional
        .get(OCR_BACKEND_ROTATION_UNDONE_METADATA_KEY)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        return Some(0);
    }
    if !metadata
        .additional
        .get(OCR_AUTO_ROTATED_METADATA_KEY)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let orientation = metadata
        .additional
        .get(OCR_ORIENTATION_DEGREES_METADATA_KEY)
        .and_then(serde_json::Value::as_i64)?;
    if !matches!(orientation, 0 | 90 | 180 | 270) {
        return None;
    }
    Some(((360 - orientation) % 360) as u16)
}

/// Geometry follows the selected native read; legacy backend responses still use their public keys.
#[cfg(feature = "ocr-pipeline")]
pub(super) fn selected_backend_correction_degrees(read: &crate::types::ExtractedDocument) -> Option<u16> {
    match read.ocr_read_receipt {
        Some(receipt) => receipt.backend_rotation.correction_degrees(),
        None => resolved_ocr_correction_degrees(&read.metadata),
    }
}
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
pub(super) fn rotate_detection(
    mut detection: crate::layout::DetectionResult,
    correction_degrees: u16,
) -> crate::layout::DetectionResult {
    let source_width = detection.page_width as f32;
    let source_height = detection.page_height as f32;
    let rotate = |x: f32, y: f32| -> (f32, f32) {
        match correction_degrees {
            90 => (source_height - y, x),
            180 => (source_width - x, source_height - y),
            270 => (y, source_width - x),
            _ => (x, y),
        }
    };
    for region in &mut detection.detections {
        let corners = [
            (region.bbox.x1, region.bbox.y1),
            (region.bbox.x2, region.bbox.y1),
            (region.bbox.x2, region.bbox.y2),
            (region.bbox.x1, region.bbox.y2),
        ];
        let rotated: Vec<(f32, f32)> = corners.into_iter().map(|(x, y)| rotate(x, y)).collect();
        region.bbox.x1 = rotated.iter().map(|(x, _)| *x).fold(f32::INFINITY, f32::min);
        region.bbox.y1 = rotated.iter().map(|(_, y)| *y).fold(f32::INFINITY, f32::min);
        region.bbox.x2 = rotated.iter().map(|(x, _)| *x).fold(f32::NEG_INFINITY, f32::max);
        region.bbox.y2 = rotated.iter().map(|(_, y)| *y).fold(f32::NEG_INFINITY, f32::max);
        if let Some(quad) = region.quad.as_mut() {
            for point in quad {
                let (x, y) = rotate(point.x, point.y);
                point.x = x;
                point.y = y;
            }
        }
    }
    if matches!(correction_degrees, 90 | 270) {
        std::mem::swap(&mut detection.page_width, &mut detection.page_height);
    }
    detection
}
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
pub(super) fn scale_detection_to_ocr_coordinates(
    detection: &crate::layout::DetectionResult,
    read: &crate::types::ExtractedDocument,
    render_width: u32,
    render_height: u32,
) -> crate::layout::DetectionResult {
    let Some((final_width, final_height)) = page_read_dimensions(read) else {
        return scale_detection_to_dimensions(detection, render_width, render_height);
    };
    let Some(correction_degrees) = selected_backend_correction_degrees(read) else {
        return scale_detection_to_dimensions(detection, final_width, final_height);
    };
    let (pre_rotation_width, pre_rotation_height) = if matches!(correction_degrees, 90 | 270) {
        (final_height, final_width)
    } else {
        (final_width, final_height)
    };
    let scaled = scale_detection_to_dimensions(detection, pre_rotation_width, pre_rotation_height);
    rotate_detection(scaled, correction_degrees)
}
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
pub(super) fn inverse_rotate_ocr_point(
    x: f64,
    y: f64,
    correction_degrees: u16,
    pre_rotation_width: f64,
    pre_rotation_height: f64,
) -> (f64, f64) {
    match correction_degrees {
        90 => (y, pre_rotation_height - x),
        180 => (pre_rotation_width - x, pre_rotation_height - y),
        270 => (pre_rotation_width - y, x),
        _ => (x, y),
    }
}
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
pub(super) fn transform_ocr_point_to_render(
    point: (u32, u32),
    correction_degrees: u16,
    pre_rotation_dimensions: (u32, u32),
    render_dimensions: (u32, u32),
) -> (u32, u32) {
    let (pre_width, pre_height) = pre_rotation_dimensions;
    let (render_width, render_height) = render_dimensions;
    let (x, y) = inverse_rotate_ocr_point(
        point.0 as f64,
        point.1 as f64,
        correction_degrees,
        pre_width as f64,
        pre_height as f64,
    );
    let render_x = (x * render_width as f64 / pre_width as f64)
        .round()
        .clamp(0.0, render_width as f64) as u32;
    let render_y = (y * render_height as f64 / pre_height as f64)
        .round()
        .clamp(0.0, render_height as f64) as u32;
    (render_x, render_y)
}
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
pub(super) fn transform_ocr_geometry_to_render(
    geometry: &crate::types::OcrBoundingGeometry,
    correction_degrees: u16,
    pre_rotation_dimensions: (u32, u32),
    render_dimensions: (u32, u32),
) -> crate::types::OcrBoundingGeometry {
    match geometry {
        crate::types::OcrBoundingGeometry::Rectangle {
            left,
            top,
            width,
            height,
        } => {
            let first = transform_ocr_point_to_render(
                (*left, *top),
                correction_degrees,
                pre_rotation_dimensions,
                render_dimensions,
            );
            let second = transform_ocr_point_to_render(
                (left.saturating_add(*width), top.saturating_add(*height)),
                correction_degrees,
                pre_rotation_dimensions,
                render_dimensions,
            );
            let left = first.0.min(second.0);
            let top = first.1.min(second.1);
            crate::types::OcrBoundingGeometry::Rectangle {
                left,
                top,
                width: first.0.max(second.0).saturating_sub(left),
                height: first.1.max(second.1).saturating_sub(top),
            }
        }
        crate::types::OcrBoundingGeometry::Quadrilateral { points } => {
            let points = points
                .iter()
                .copied()
                .map(|point| {
                    transform_ocr_point_to_render(
                        point.into(),
                        correction_degrees,
                        pre_rotation_dimensions,
                        render_dimensions,
                    )
                    .into()
                })
                .collect();
            crate::types::OcrBoundingGeometry::Quadrilateral { points }
        }
    }
}
/// Whether a processed-image pixel space and a render raster can be related by a scale at all.
///
/// ~keep A >1% divergence between the two axes' scale factors means the two rasters are not the
/// same page, so no per-axis scale maps one onto the other; the same bar the standalone-image
/// route applies in `extractors::image::whole_image_ocr_coordinate_transform`, and the tolerance
/// is that route's constant so the two cannot drift apart.
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
fn ocr_render_scale_is_trustworthy(processed_dimensions: (u32, u32), render_dimensions: (u32, u32)) -> bool {
    let (processed_width, processed_height) = processed_dimensions;
    let (render_width, render_height) = render_dimensions;
    if processed_width == 0 || processed_height == 0 || render_width == 0 || render_height == 0 {
        return false;
    }
    let scale_x = f64::from(render_width) / f64::from(processed_width);
    let scale_y = f64::from(render_height) / f64::from(processed_height);
    (scale_x - scale_y).abs() / scale_x.max(scale_y)
        <= crate::extractors::image::MAX_OCR_COORDINATE_SCALE_RELATIVE_DIFFERENCE
}
/// Map OCR elements from the backend's processed-image pixel space into the render raster's, or
/// report that the two spaces cannot be related.
///
/// ~keep Returns `None` -- never untransformed elements -- when the backend reported no processed
/// dimensions, auto-rotated without a usable orientation, or reported a raster that is not a
/// scaled copy of the render raster. Handing back untransformed elements was silent and
/// destructive: Tesseract normalizes to `target_dpi` (300) against a ~150 dpi page render, so
/// every word box sat ~2x outside the render-space table bbox, `select_table_elements`'
/// `MIN_CELL_ELEMENT_IOW` test dropped all of them, and the region published a table holding none
/// of the page's values. PaddleOCR records its processed dims as the unresized raster, which is
/// why the same route was sound there (xberg-io/xberg#1813). The caller must skip TATR on `None`
/// rather than run it on elements in the wrong space.
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
pub(super) fn transform_ocr_elements_to_render_space(
    elements: &[crate::types::OcrElement],
    read: &crate::types::ExtractedDocument,
    render_width: u32,
    render_height: u32,
) -> Option<Vec<crate::types::OcrElement>> {
    let (final_width, final_height) = page_read_dimensions(read)?;
    let correction_degrees = selected_backend_correction_degrees(read);
    if read.ocr_read_receipt.is_none()
        && correction_degrees.is_none()
        && read
            .metadata
            .additional
            .get(OCR_AUTO_ROTATED_METADATA_KEY)
            .and_then(serde_json::Value::as_bool)
            == Some(true)
    {
        return None;
    }
    let correction_degrees = correction_degrees.unwrap_or(0);
    let pre_rotation_dimensions = if matches!(correction_degrees, 90 | 270) {
        (final_height, final_width)
    } else {
        (final_width, final_height)
    };
    if !ocr_render_scale_is_trustworthy(pre_rotation_dimensions, (render_width, render_height)) {
        return None;
    }
    Some(
        elements
            .iter()
            .cloned()
            .map(|mut element| {
                element.geometry = transform_ocr_geometry_to_render(
                    &element.geometry,
                    correction_degrees,
                    pre_rotation_dimensions,
                    (render_width, render_height),
                );
                element
            })
            .collect(),
    )
}

/// Scale factor from OCR raster pixels to PDF points for one page, used to convert
/// pixel-derived font-size proxies into the same unit as the heading heuristic's
/// absolute-point constants (see `pdf::structure::adapters::resolve_ocr_font_size_pt`).
///
/// Requires the PDF document this OCR pass rendered from (`lazy_pdf_render_state`);
/// when that is unavailable — the caller supplied pre-rendered `images` directly, so
/// there is no `xberg_native_pdf::PdfDocument` in hand to read a MediaBox from — falls back
/// to `1.0` (pixels treated as points). That degrades the absolute-gap term of the
/// heading heuristic back toward today's behavior for that call path only; the
/// ratio-based term, which dominates in practice, is scale-invariant and unaffected.
#[cfg(feature = "ocr-pipeline")]
// Both readers are the OCR-document assembly blocks in `extract_with_ocr_for_page` -- one
// gated on `layout-detection` *with* `ocr`/`ocr-wasm`, the other on `not(layout-detection)`.
// `layout-detection` without either OCR frontend (the `formula-recognition,pdf` CI leg)
// compiles both out while `ocr-pipeline` still brings this function in. ~keep
#[cfg_attr(
    all(feature = "layout-detection", not(feature = "ocr"), not(feature = "ocr-wasm")),
    allow(dead_code)
)]
pub(super) fn ocr_points_per_pixel(
    lazy_pdf_render_state: Option<&super::rendering::FullPdfRenderState>,
    page_idx: usize,
    page_height_px: u32,
) -> f32 {
    if page_height_px == 0 {
        return 1.0;
    }
    lazy_pdf_render_state
        .map(|(doc, _, _)| page_dimensions_pt(doc, page_idx).1 / page_height_px as f32)
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .unwrap_or(1.0)
}
#[cfg(all(any(feature = "ocr", feature = "ocr-wasm"), feature = "layout-detection"))]
pub(super) fn assemble_ocr_page_paragraphs(
    doc: &crate::types::internal::InternalDocument,
    page_height: u32,
    detection: Option<&crate::layout::DetectionResult>,
    points_per_pixel: f32,
    // The page's PDF `/Rotate` value (0/90/180/270), or `0` when unknown (e.g. no
    // `pdf` feature). Threaded to the detached-list-marker reattachment passes
    // below so their baseline/indent comparisons run in the rotation-corrected
    // frame instead of the raw raster one (#760) -- see
    // `pdf::structure::pipeline::DetachedMarkerFrame`.
    page_rotation_degrees: u32,
    #[cfg(feature = "ocr")] order_lines: Option<&mut crate::pdf::structure::adapters::LayoutLineOrder<'_>>,
) -> Vec<crate::pdf::structure::types::PdfParagraph> {
    // `doc`'s bbox AND ocr_geometry are still both raw OCR raster pixels at this point in
    // the pure-OCR route (the pixel -> point rescale runs later, in
    // `build_pipeline_ocr_page_document`), so one real points-per-pixel ratio scales both
    // font-size fallback branches identically. See
    // `pdf::structure::adapters::OcrFontSizeScale` for the mixed route, where that is not
    // true.
    let font_size_scale = crate::pdf::structure::adapters::OcrFontSizeScale::uniform(points_per_pixel);
    #[cfg(feature = "ocr")]
    if let Some(detection) = detection {
        let hints = super::super::layout_hints::detection_to_layout_hints_pixel_space(detection, page_height as f32);
        let mut paragraphs = match order_lines {
            Some(order) => crate::pdf::structure::adapters::ocr_doc_to_layout_paragraphs_ordered(
                doc,
                page_height,
                &hints,
                0.5,
                0.2,
                font_size_scale,
                Some(order),
            ),
            None => crate::pdf::structure::adapters::ocr_doc_to_layout_paragraphs(
                doc,
                page_height,
                &hints,
                0.5,
                0.2,
                font_size_scale,
            ),
        };
        apply_ocr_text_list_fallback(&mut paragraphs);
        // #729: a bare marker no ML hint ever classified (`is_list_item` still
        // `false`) is invisible to `reattach_ocr_layout_list_markers` below, whose
        // marker-side test requires the opposite -- see
        // `adapters::reattach_detached_ocr_list_markers`'s doc comment. Runs first so
        // both passes only ever see markers still in their own precondition's state.
        crate::pdf::structure::adapters::reattach_detached_ocr_list_markers(&mut paragraphs, page_rotation_degrees);
        // #729: `regroup_layout_lines_by_element` (above, inside
        // `ocr_doc_to_layout_paragraphs`) isolates an ML-hinted list marker into its
        // own paragraph and never rejoins it to its body. Gated independently of
        // `pipeline::REATTACH_DETACHED_LIST_MARKERS` -- see
        // `adapters::REATTACH_OCR_LAYOUT_LIST_MARKERS`'s doc comment.
        crate::pdf::structure::adapters::reattach_ocr_layout_list_markers(&mut paragraphs, page_rotation_degrees);
        if std::env::var_os("XBERG_PROOF_HARDY_6067").is_some() {
            use crate::pdf::structure::types::LayoutHintClass::Formula;
            let formula_hints = hints.iter().filter(|hint| hint.class_name == Formula).count();
            let confident = hints
                .iter()
                .filter(|hint| hint.class_name == Formula && hint.confidence >= 0.5)
                .count();
            let typed = paragraphs
                .iter()
                .filter(|paragraph| paragraph.is_formula && paragraph.layout_class == Some(Formula))
                .count();
            #[allow(clippy::print_stderr)]
            eprintln!("hardy_6067 paragraphs hints={formula_hints} confident={confident} typed={typed}");
        }
        return paragraphs;
    }
    // Both parameters are read only by the `#[cfg(feature = "ocr")]` block above, but this
    // function is gated on `any(ocr, ocr-wasm)`, so `ocr-wasm` + `layout-detection` leaves
    // them unread. No CI leg builds that pair, so nothing catches it. ~keep
    #[cfg(not(feature = "ocr"))]
    let _ = (detection, page_rotation_degrees);

    crate::pdf::structure::adapters::ocr_doc_to_paragraphs(doc, page_height, font_size_scale)
}
#[cfg(pdf_ocr)]
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct OcrMarginFilterOutcome {
    pub(super) removed: bool,
    pub(super) missing_geometry: bool,
}
#[cfg(pdf_ocr)]
pub(super) fn filter_structured_ocr_page_by_page_margins(
    doc: &mut crate::types::internal::InternalDocument,
    page_height: f32,
    margins: crate::pdf::native::text::PageMarginFractions,
) -> OcrMarginFilterOutcome {
    if margins.top == 0.0 && margins.bottom == 0.0 {
        return OcrMarginFilterOutcome::default();
    }
    let original = std::mem::take(&mut doc.elements);
    let mut map = vec![None; original.len()];
    let mut outcome = OcrMarginFilterOutcome::default();
    for (index, element) in original.into_iter().enumerate() {
        let keep = if let Some(bbox) = element.bbox {
            crate::pdf::native::text::baseline_is_inside_page_margins(
                page_height - bbox.y1 as f32,
                0.0,
                page_height,
                margins,
            )
        } else {
            outcome.missing_geometry = true;
            true
        };
        if keep {
            map[index] = Some(doc.elements.len() as u32);
            doc.elements.push(element);
        } else {
            outcome.removed = true;
        }
    }
    remap_relationships(&mut doc.relationships, &map, &doc.elements);
    outcome
}
#[cfg(pdf_ocr)]
pub(super) fn filter_ocr_paragraphs_by_page_margins(
    paragraphs: &mut Vec<crate::pdf::structure::types::PdfParagraph>,
    page_height: f32,
    margins: crate::pdf::native::text::PageMarginFractions,
) -> OcrMarginFilterOutcome {
    if margins.top == 0.0 && margins.bottom == 0.0 {
        return OcrMarginFilterOutcome::default();
    }

    let original_len = paragraphs.len();
    let mut missing_geometry = original_len == 0;
    paragraphs.retain(|paragraph| {
        let Some((_, baseline_y, _, _)) = paragraph.block_bbox else {
            missing_geometry = true;
            return true;
        };
        crate::pdf::native::text::baseline_is_inside_page_margins(baseline_y, 0.0, page_height, margins)
    });

    OcrMarginFilterOutcome {
        removed: paragraphs.len() != original_len,
        missing_geometry,
    }
}
#[cfg(pdf_ocr)]
pub(super) fn filter_ocr_elements_by_page_margins(
    elements: &mut Vec<crate::types::OcrElement>,
    page_height: u32,
    margins: crate::pdf::native::text::PageMarginFractions,
) -> OcrMarginFilterOutcome {
    if margins.top == 0.0 && margins.bottom == 0.0 {
        return OcrMarginFilterOutcome::default();
    }
    if page_height == 0 {
        return OcrMarginFilterOutcome {
            removed: false,
            missing_geometry: !elements.is_empty(),
        };
    }

    let original_len = elements.len();
    let mut missing_geometry = false;
    elements.retain(|element| {
        let bottom_y = match &element.geometry {
            crate::types::OcrBoundingGeometry::Rectangle { top, width, height, .. } if *width > 0 && *height > 0 => {
                top.saturating_add(*height)
            }
            crate::types::OcrBoundingGeometry::Quadrilateral { points } if points.len() == 4 => {
                let min_x = points.iter().map(|point| point.x).min().unwrap_or(0);
                let max_x = points.iter().map(|point| point.x).max().unwrap_or(0);
                let min_y = points.iter().map(|point| point.y).min().unwrap_or(0);
                let max_y = points.iter().map(|point| point.y).max().unwrap_or(0);
                if min_x == max_x || min_y == max_y {
                    missing_geometry = true;
                    return true;
                }
                max_y
            }
            _ => {
                missing_geometry = true;
                return true;
            }
        };
        let baseline_y = page_height.saturating_sub(bottom_y.min(page_height)) as f32;
        crate::pdf::native::text::baseline_is_inside_page_margins(baseline_y, 0.0, page_height as f32, margins)
    });

    OcrMarginFilterOutcome {
        removed: elements.len() != original_len,
        missing_geometry,
    }
}
#[cfg(pdf_ocr)]
pub(super) fn public_ocr_elements_for_pdf_page(
    elements: &mut [crate::types::OcrElement],
    config: &crate::core::config::ocr::OcrConfig,
    page_number: u32,
    page_height: u32,
    margins: crate::pdf::native::text::PageMarginFractions,
) -> (Vec<crate::types::OcrElement>, OcrMarginFilterOutcome) {
    for element in elements.iter_mut() {
        element.page_number = page_number;
    }
    let mut public_elements = filter_public_ocr_elements(elements, config);
    let outcome = filter_ocr_elements_by_page_margins(&mut public_elements, page_height, margins);
    if outcome.removed {
        public_elements = filter_public_ocr_elements(&public_elements, config);
    }
    (public_elements, outcome)
}
#[cfg(pdf_ocr)]
pub(super) fn should_use_document_processing(
    supports_document_processing: bool,
    path_available: bool,
    margins: crate::pdf::native::text::PageMarginFractions,
) -> bool {
    supports_document_processing && path_available && margins.top == 0.0 && margins.bottom == 0.0
}
#[cfg(pdf_ocr)]
pub(super) fn ocr_paragraphs_plain_text(paragraphs: &[crate::pdf::structure::types::PdfParagraph]) -> String {
    paragraphs
        .iter()
        .map(|paragraph| {
            if !paragraph.text.is_empty() {
                return paragraph.text.clone();
            }
            paragraph
                .lines
                .iter()
                .map(|line| {
                    line.segments
                        .iter()
                        .map(|segment| segment.text.as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|text| !text.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}
#[cfg(pdf_ocr)]
pub(super) fn ocr_margin_filter_capability_warning() -> crate::types::ProcessingWarning {
    crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("ocr"),
        message: std::borrow::Cow::Borrowed(
            "Configured PDF page margins could not be applied to some OCR text because the backend did not return \
             text geometry; that OCR text was preserved unfiltered.",
        ),
    }
}
// Both call sites are the OCR-paragraph assembly blocks in `extract_with_ocr_for_page`:
// one gated on `layout-detection` *with* `ocr`/`ocr-wasm`, the other on
// `not(layout-detection)`. `layout-detection` without either OCR frontend (the
// `formula-recognition,pdf` CI leg) compiles both out, so a bare
// `any(ocr, ocr-pipeline)` gate here left the function -- and pipeline.rs's import of
// it -- with no caller. ~keep
#[cfg(all(
    feature = "ocr-pipeline",
    any(feature = "ocr", feature = "ocr-wasm", not(feature = "layout-detection"))
))]
pub(super) fn apply_ocr_layout_content_filter(
    paragraphs: &mut [crate::pdf::structure::types::PdfParagraph],
    config: &ExtractionConfig,
) {
    let Some(filter) = config.content_filter.as_ref() else {
        return;
    };
    crate::pdf::structure::pipeline::un_mark_layout_furniture_per_config(
        paragraphs,
        filter.include_headers,
        filter.include_footers,
        filter.include_footnotes,
    );
}
/// Fill in `is_list_item` for paragraphs the OCR layout route left unclassified,
/// and OVERRIDE a layout classification that disagrees with an unambiguous text
/// list marker.
///
/// `ocr_doc_to_layout_paragraphs` (`crate::pdf::structure::adapters`) -- the OCR
/// counterpart of the native-PDF `finalize_paragraph`
/// (`crate::pdf::structure::pipeline`) -- derives `is_list_item` *exclusively* from
/// a layout-detection `ListItem` hint at >= 0.8 confidence
/// (`crate::pdf::structure::layout_classify::apply_hint_to_paragraph`). It never
/// falls back to a text-level marker check the way the native-PDF assembler always
/// does (`looks_like_list_item` runs unconditionally in `finalize_paragraph`,
/// independent of any layout hint). RT-DETR-style layout models commonly detect a
/// run of bulleted/numbered lines as one "Text" region rather than per-item
/// `ListItem` boxes, or miss/mislabel individual items outright -- including,
/// observed on `ordinance_2197_scanned.pdf`, classifying a numbered item as a
/// `Title`/`SectionHeader` (`## 8. Maximum height of structures: 50'`). When that
/// happens the item silently loses its list classification, and
/// `heuristically_restructured_ocr_pages`'s document-wide "already structured" gate
/// then refuses to re-derive it from segments, because that gate exists precisely
/// to protect a *correct* layout classification found elsewhere in the document
/// (see its doc comment). See #695.
///
/// This adds a text-marker pass directly onto the paragraphs the layout route
/// already built, so layout ADDS structure instead of silently dropping or
/// misclassifying what the text alone would have shown:
/// - A paragraph left with no classification at all (the common case) is filled in.
/// - A paragraph the layout route classified as a heading (`heading_level.is_some()`,
///   ordinarily from a `Title`/`SectionHeader` hint) is OVERRIDDEN when its text
///   unambiguously opens with a list marker: `heading_level` is cleared so the two
///   classifications never coexist (`assembly.rs`'s paragraph-to-element step checks
///   `heading_level` first and would otherwise render it as a heading, silently
///   discarding the list flag this function just set). This is safe specifically
///   because `looks_like_list_item` already rejects numbered SECTION headings via
///   `is_numbered_section_heading` ("1. INTRODUCTION", "3.2 Methods", "IV. Results"),
///   so text that passes the predicate is not a real heading in the first place --
///   the layout hint was wrong, not the text shape.
/// - A paragraph classified as code, a formula, or page furniture is NEVER touched:
///   those classifications are about the paragraph's *nature*, not a competing guess
///   at the same nature the way a `Text`/heading misclassification is, so a
///   coincidental marker-shaped prefix (a numbered code line, an OCR'd page-footer
///   digit) must not flip them.
/// - A paragraph the layout route already classified as a list item is left as-is.
///
/// Also reused, unmodified, as a *post-heuristic* fallback on the non-layout OCR
/// routes (`extract_mixed_ocr_native`, `run_ocr_pipeline`) for pages the document-global
/// heading/list heuristic (`heuristically_restructured_ocr_pages`) never classified --
/// either because it declined to run at all (`Plain` output, or another page in the same
/// document already carried an ML layout classification) or because it dropped a page
/// during the page split. Applying it there too (instead of only after ML layout hints)
/// closes the gap where a non-layout OCR document got zero list-item recovery of any kind
/// (#713). It is applied strictly *after* the heuristic has had its chance, never before:
/// pre-setting `is_list_item` earlier would itself flip `heuristically_restructured_ocr_pages`'s
/// "already structured" gate and skip heading detection for the whole document, trading a
/// list-item win for a heading-detection regression -- see that function's own doc comment.
#[cfg(feature = "ocr-pipeline")]
pub(super) fn apply_ocr_text_list_fallback(paragraphs: &mut [crate::pdf::structure::types::PdfParagraph]) {
    for paragraph in paragraphs.iter_mut() {
        if paragraph.is_list_item || paragraph.is_code_block || paragraph.is_formula || paragraph.is_page_furniture {
            continue;
        }
        // OCR reads the table number `54.529` as `54. 529`. As a list item it would take another number. ~keep
        let has_letters = paragraph.text.chars().any(char::is_alphabetic);
        if has_letters && crate::pdf::structure::pipeline::looks_like_list_item(paragraph.text.trim()) {
            paragraph.is_list_item = true;
            paragraph.heading_level = None;
            paragraph.layout_class = Some(crate::pdf::structure::types::LayoutHintClass::ListItem);
        }
    }
}
/// Rebuild paragraphs from the flat OCR text for each page that has none.
///
/// A page whose text the backend found entirely claimed by detected tables (#1571) is not
/// refilled: its flat text holds only lines the tables already carry, so a refill would print the
/// table a second time ahead of it. Keyed to that backend report rather than to the presence of a
/// table, because an embedded-image retry can add tables and text to a page whose own pass was
/// blank. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(super) fn fill_unstructured_ocr_pages(
    page_paragraphs: &mut [Option<Vec<crate::pdf::structure::types::PdfParagraph>>],
    page_texts: &[String],
    pages_text_claimed_by_tables: &[bool],
) {
    for (page_index, paragraphs) in page_paragraphs.iter_mut().enumerate() {
        let claimed_by_tables = pages_text_claimed_by_tables.get(page_index).copied().unwrap_or(false);
        if paragraphs.as_ref().is_none_or(Vec::is_empty) && !claimed_by_tables {
            let fallback = crate::pdf::structure::adapters::ocr_text_to_paragraphs(&page_texts[page_index]);
            if !fallback.is_empty() {
                *paragraphs = Some(fallback);
            }
        }
    }
}

#[cfg(feature = "ocr-pipeline")]
pub(super) fn ocr_paragraphs_already_structured(paragraphs: &[crate::pdf::structure::types::PdfParagraph]) -> bool {
    paragraphs
        .iter()
        .any(|paragraph| paragraph.heading_level.is_some() || paragraph.is_list_item)
}

#[cfg(feature = "ocr-pipeline")]
pub(super) fn ocr_page_has_layout_formula(paragraphs: &[crate::pdf::structure::types::PdfParagraph]) -> bool {
    use crate::pdf::structure::types::LayoutHintClass;

    paragraphs
        .iter()
        .any(|paragraph| paragraph.is_formula && paragraph.layout_class == Some(LayoutHintClass::Formula))
}

/// Run the document-global heading/list heuristic
/// (`pdf::structure::extract_document_structure_from_segments`, the same font-clustering
/// pass the native xberg_native_pdf path uses) over already-built OCR paragraphs.
///
/// The heuristic is document-global: `build_heading_map` clusters font sizes across
/// every page, and `sparse_multi_page_heading_map` needs at least two pages in hand.
/// `ocr_doc_to_paragraphs` / `ocr_doc_to_layout_paragraphs` build paragraphs one OCR
/// page at a time as OCR runs, so they cannot host this pass -- it can only run once
/// every page's paragraphs exist, i.e. here, after the whole document has been OCR'd.
///
/// Returns `None` (leaving the caller's pre-existing, unstructured assembly in place)
/// when:
/// - `config.output_format` is [`OutputFormat::Plain`]: plain-text output must stay
///   byte-identical to before this heuristic existed. The heuristic only ever changes
///   `heading_level` / `is_list_item`, which downstream assembly turns into different
///   `ElementKind`s -- never touched for `Plain`.
/// - A paragraph already carries a heading or list item from layout detection (`ocr_doc_to_layout_paragraphs`). That path already recovers
///   structure (measured 13/12/13 headings on the reference fixture); re-deriving
///   structure from bare segments would discard that classification, not add to it.
/// - The heuristic itself returns no elements, or errors (logged, not propagated: the
///   caller's existing unstructured assembly is always a safe fallback here).
///
/// `page_heights` must be in the same frame as each page's paragraph boxes.
#[cfg(feature = "ocr-pipeline")]
pub(super) fn heuristically_restructured_ocr_pages(
    pages: &[Vec<crate::pdf::structure::types::PdfParagraph>],
    page_heights: &[f32],
    collected_tables: &[crate::types::Table],
    config: &ExtractionConfig,
) -> Option<crate::types::internal::InternalDocument> {
    heuristically_restructured_ocr_pages_with_furniture_strip(pages, collected_tables, config, |pages, filter| {
        crate::pdf::structure::pipeline::strip_repeating_text_from_pages(
            pages,
            page_heights,
            filter.include_headers,
            filter.include_footers,
        );
    })
}

/// [`heuristically_restructured_ocr_pages`] with the cross-page furniture pass supplied by the
/// caller, for pages whose paragraph boxes are not all in one frame (#3898).
#[cfg(feature = "ocr-pipeline")]
pub(super) fn heuristically_restructured_ocr_pages_with_furniture_strip(
    pages: &[Vec<crate::pdf::structure::types::PdfParagraph>],
    collected_tables: &[crate::types::Table],
    config: &ExtractionConfig,
    strip_furniture: impl Fn(
        &mut [Vec<crate::pdf::structure::types::PdfParagraph>],
        &crate::core::config::ContentFilterConfig,
    ),
) -> Option<crate::types::internal::InternalDocument> {
    if config.output_format == crate::core::config::OutputFormat::Plain && config.content_filter.is_none() {
        return None;
    }
    let filter = config.content_filter.clone().unwrap_or_default();
    let keep_all = pages.iter().any(|page| ocr_paragraphs_already_structured(page))
        || (pages.iter().any(|page| ocr_page_has_layout_formula(page))
            && pages
                .iter()
                .filter(|page| !page.is_empty())
                .all(|page| ocr_page_has_layout_formula(page)));
    if keep_all {
        // A structured page keeps its classification; only an explicit strip makes this
        // pass the one that assembles it. The caller's fallback strips by default.
        if !config
            .content_filter
            .as_ref()
            .is_some_and(|configured| configured.strip_repeating_text)
        {
            return None;
        }
        let mut filtered_pages = pages.to_vec();
        strip_furniture(&mut filtered_pages, &filter);
        for page in &mut filtered_pages {
            apply_ocr_text_list_fallback(page);
        }
        return Some(crate::pdf::structure::assemble_internal_document(
            filtered_pages,
            collected_tables,
            None,
            &[],
            &Default::default(),
        ));
    }

    // Furniture leaves the OCR paragraphs before the document-global pass reads them:
    // that pass is later checked against the same paragraphs, and its prose-retention
    // guard would read a deliberately dropped header as lost content.
    let stripped_pages;
    let pages = if filter.strip_repeating_text {
        let mut stripped = pages.to_vec();
        strip_furniture(&mut stripped, &filter);
        stripped_pages = stripped;
        stripped_pages.as_slice()
    } else {
        pages
    };

    // Keep classified formula pages in their original geometry and order. The
    // reconstruction still sees all unclassified pages at their original indices.
    let mut remaining_pages;
    let mut retained_pages = ahash::AHashMap::new();
    let mut retained_text = ahash::AHashMap::new();
    let mut remaining_tables;
    let (pages, collected_tables) = if pages.iter().any(|page| ocr_page_has_layout_formula(page)) {
        remaining_pages = pages.to_vec();
        let mut tables_by_page = ahash::AHashMap::<_, Vec<_>>::new();
        remaining_tables = Vec::new();
        for table in collected_tables {
            if pages
                .get(table.page_number.saturating_sub(1) as usize)
                .is_some_and(|page| table.page_number != 0 && ocr_page_has_layout_formula(page))
            {
                tables_by_page.entry(table.page_number).or_default().push(table.clone());
            } else {
                remaining_tables.push(table.clone());
            }
        }
        for (page_number, paragraphs) in (1u32..).zip(&mut remaining_pages) {
            if ocr_page_has_layout_formula(paragraphs) {
                apply_ocr_text_list_fallback(paragraphs);
                let tables = tables_by_page.remove(&page_number).unwrap_or_default();
                let doc =
                    crate::pdf::structure::assemble_single_page_document(std::mem::take(paragraphs), &tables, None);
                let text = crate::rendering::render_plain(&doc);
                retained_text.insert(page_number, text);
                retained_pages.insert(page_number, doc);
            }
        }
        (remaining_pages.as_slice(), remaining_tables.as_slice())
    } else {
        (pages, collected_tables)
    };

    let all_page_segments = crate::pdf::structure::adapters::segments_from_ocr_pages(pages);
    let k_clusters = config
        .pdf_options
        .as_ref()
        .and_then(|opts| opts.hierarchy.as_ref())
        .map(|hierarchy| hierarchy.k_clusters)
        .unwrap_or_else(|| crate::core::config::HierarchyConfig::default().k_clusters);
    let (include_headers, include_footers, include_footnotes, include_watermarks) = (
        filter.include_headers,
        filter.include_footers,
        filter.include_footnotes,
        filter.include_watermarks,
    );

    let result = crate::pdf::structure::extract_document_structure_from_segments(
        all_page_segments,
        crate::pdf::structure::SegmentStructureConfig {
            k_clusters,
            tables: collected_tables,
            outline_entries: &[],
            // Furniture was already removed above, so the pass must not mark twice.
            strip_repeating_text: false,
            include_headers,
            include_footers,
            include_footnotes,
            include_watermarks,
            used_structure_tree: false,
            ocr_text: true,
            image_positions: &[],
            images: None,
            inject_placeholders: false,
            layout_hints: None,
            allow_single_column: true,
            cancel_token: config.runtime.cancel_token.as_ref(),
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
    );

    match result {
        Ok(mut doc)
            if !doc.elements.is_empty() && restructured_document_retains_prose(pages, collected_tables, &doc) =>
        {
            promote_isolated_title_lines(&mut doc);
            promote_lone_numbered_titles(&mut doc);
            merge_ocr_page_documents(&mut doc, &retained_text, &retained_pages, true);
            Some(doc)
        }
        Ok(_) => None,
        Err(error) => {
            tracing::warn!(
                error = %error,
                "OCR document-level heading/list heuristic failed; falling back to unstructured OCR paragraphs"
            );
            None
        }
    }
}

/// Fewest and most words of a line read as a section title by [`promote_isolated_title_lines`].
#[cfg(feature = "ocr-pipeline")]
const ISOLATED_TITLE_WORDS: std::ops::RangeInclusive<usize> = 2..=12;
/// Fewest words of the paragraph a title must introduce.
#[cfg(feature = "ocr-pipeline")]
const MIN_TITLED_PARAGRAPH_WORDS: usize = 15;
/// Share of a title's content words that must start with a capital letter.
#[cfg(feature = "ocr-pipeline")]
const MIN_TITLE_CAPITALISED_SHARE: f64 = 0.75;
/// Words a title case leaves in lower case.
#[cfg(feature = "ocr-pipeline")]
const TITLE_MINOR_WORDS: &[&str] = &[
    "a", "an", "and", "as", "at", "by", "for", "from", "in", "of", "on", "or", "that", "the", "to", "vs", "with",
];

/// Make section headings of the title lines in a document whose type sizes gave none.
///
/// OCR line heights of a scanned report rarely separate its headings from its body
/// (multi_page_scanned: every paragraph between 20 and 26 px), so the size clustering finds
/// no heading at all. A title still reads as one: a single title-case line without closing
/// punctuation, written once in the document, that opens a paragraph of prose. Running only
/// when no heading was found keeps every size-derived structure as it is; the closing
/// punctuation, title-case, single-occurrence and page-number rules keep out wrapped sentence
/// ends, list labels, running headers and folios. ~keep
#[cfg(feature = "ocr-pipeline")]
fn promote_isolated_title_lines(doc: &mut crate::types::internal::InternalDocument) {
    use crate::types::document_structure::ContentLayer;
    use crate::types::internal::ElementKind;

    if doc
        .elements
        .iter()
        .any(|element| matches!(element.kind, ElementKind::Heading { .. } | ElementKind::Title))
    {
        return;
    }
    let body: Vec<usize> = doc
        .elements
        .iter()
        .enumerate()
        .filter(|(_, element)| {
            element.layer == ContentLayer::Body
                && matches!(element.kind, ElementKind::Paragraph | ElementKind::ListItem { .. })
        })
        .map(|(index, _)| index)
        .collect();
    let mut occurrences = std::collections::HashMap::<&str, usize>::new();
    for &index in &body {
        *occurrences.entry(doc.elements[index].text.trim()).or_default() += 1;
    }
    let titles: Vec<usize> = body
        .windows(2)
        .filter(|pair| {
            let (title, next) = (&doc.elements[pair[0]], &doc.elements[pair[1]]);
            let text = title.text.trim();
            title.kind == ElementKind::Paragraph
                && occurrences.get(text) == Some(&1)
                && is_isolated_title(text)
                && next.text.split_whitespace().count() >= MIN_TITLED_PARAGRAPH_WORDS
        })
        .map(|pair| pair[0])
        .collect();
    for index in titles {
        doc.elements[index].kind = ElementKind::Heading { level: 2 };
    }
}

/// Most words after the number of a numbered line read as a title by
/// [`promote_lone_numbered_titles`].
#[cfg(feature = "ocr-pipeline")]
const MAX_NUMBERED_TITLE_WORDS: usize = 5;
/// Fewest words of the paragraph a numbered title must introduce.
#[cfg(feature = "ocr-pipeline")]
const MIN_NUMBERED_TITLED_PARAGRAPH_WORDS: usize = 8;

/// Make section headings of the numbered title lines the list pass read as one-item lists.
///
/// A scanned action plan titles each commitment "4. Leading" or "2. Good progress" above a
/// sentence (nougat_005); the marker makes each a separate ordered list of one item. A real
/// list item has a neighbouring item, so only an ordered item with no list item on either
/// side, a few words of text without closing punctuation, and a paragraph of prose after it
/// becomes a heading, keeping its number. ~keep
#[cfg(feature = "ocr-pipeline")]
fn promote_lone_numbered_titles(doc: &mut crate::types::internal::InternalDocument) {
    use crate::types::document_structure::ContentLayer;
    use crate::types::internal::ElementKind;

    let body: Vec<usize> = doc
        .elements
        .iter()
        .enumerate()
        .filter(|(_, element)| element.layer == ContentLayer::Body)
        .map(|(index, _)| index)
        .collect();
    let is_list_item = |index: Option<&usize>| {
        index.is_some_and(|&index| matches!(doc.elements[index].kind, ElementKind::ListItem { .. }))
    };
    let titles: Vec<usize> = body
        .iter()
        .enumerate()
        .filter(|&(position, &index)| {
            let element = &doc.elements[index];
            let Some(next) = body.get(position + 1).map(|&next| &doc.elements[next]) else {
                return false;
            };
            element.kind == (ElementKind::ListItem { ordered: true })
                && element.list_item_source_label().is_some()
                && !is_list_item(position.checked_sub(1).and_then(|previous| body.get(previous)))
                && is_numbered_title_text(element.text.trim())
                && next.kind == ElementKind::Paragraph
                && next.text.split_whitespace().count() >= MIN_NUMBERED_TITLED_PARAGRAPH_WORDS
        })
        .map(|(_, &index)| index)
        .collect();
    for index in titles {
        let element = &mut doc.elements[index];
        let Some(label) = element.take_list_item_source_label() else {
            continue;
        };
        let shift = label.len() + 1;
        let removed = element.text.len() - element.text.trim_start().len();
        let title = format!("{label} {}", element.text.trim_start());
        element.text = title;
        for annotation in &mut element.annotations {
            annotation.start = (annotation.start as usize + shift).saturating_sub(removed) as u32;
            annotation.end = (annotation.end as usize + shift).saturating_sub(removed) as u32;
        }
        element.kind = ElementKind::Heading { level: 2 };
    }
}

#[cfg(feature = "ocr-pipeline")]
fn is_numbered_title_text(text: &str) -> bool {
    let words = text.split_whitespace().count();
    !text.contains('\n')
        && (1..=MAX_NUMBERED_TITLE_WORDS).contains(&words)
        && text.starts_with(char::is_uppercase)
        && text.ends_with(char::is_alphanumeric)
}

#[cfg(feature = "ocr-pipeline")]
fn is_isolated_title(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    if text.contains('\n') || !ISOLATED_TITLE_WORDS.contains(&words.len()) {
        return false;
    }
    let (Some(first), Some(last)) = (text.chars().next(), text.chars().last()) else {
        return false;
    };
    if !first.is_uppercase() || !(last.is_alphanumeric() || last == ')') {
        return false;
    }
    let lower = text.to_lowercase();
    if lower.strip_prefix("page").is_some_and(|rest| {
        rest.trim_start()
            .starts_with(|character: char| character.is_ascii_digit())
    }) {
        return false;
    }
    let content: Vec<&str> = words
        .into_iter()
        .filter(|word| {
            word.starts_with(char::is_alphabetic) && !TITLE_MINOR_WORDS.contains(&word.to_lowercase().as_str())
        })
        .collect();
    let capitalised = content
        .iter()
        .filter(|word| word.starts_with(char::is_uppercase))
        .count();
    !content.is_empty() && capitalised as f64 >= MIN_TITLE_CAPITALISED_SHARE * content.len() as f64
}

/// Every canonical alphanumeric character of the baseline text must survive in the
/// restructured text for the document-global heuristic's output to be trusted (GH#1622).
///
/// `extract_document_structure_from_segments` rebuilds paragraphs from bare
/// `SegmentData` geometry with no knowledge of the ML layout regions (Picture, Table)
/// that `ocr_doc_to_layout_paragraphs` already classified -- it can silently drop a
/// segment its own font-clustering heuristic treats as furniture or noise. The
/// previous gate here only asked whether the *whole document* still had one non-empty,
/// non-table element (`.any(..)`), so a single surviving word anywhere passed it even
/// when an entire page's body vanished; measurement-discipline requires an absolute
/// count, not a document-wide existence check.
///
/// This is a hardening of a guard proven too weak on its own terms, not a confirmed fix
/// for any specific report: GH#1622's "entire page body lost" symptom was not reproduced
/// on the fixture available while investigating it (that document never exercises this
/// heuristic branch at all, since it already carries ML-detected headings).
///
/// Compares CHARACTERS, not words: a first attempt compared word tokens and regressed two
/// existing tests (`mixed_ocr_*_route_promotes_document_global_headings`). The restructuring
/// pass legitimately re-wraps text across the line/segment boundaries it reads -- on that
/// fixture, "list of findings" split across a line break came back as "list offindings",
/// dropping one space. No content word was lost, but word-level tokenization sees "of" and
/// "findings" vanish and "offindings" appear, reading a benign re-wrap as loss. Every
/// underlying letter is still present and in order-preserving-enough position; comparing the
/// alphanumeric character multiset (ignoring whitespace/word-boundary placement entirely,
/// the same way `pdf::structure::assembly::table_coverage_tokens` ignores punctuation
/// placement) is insensitive to exactly this class of re-wrap while remaining exactly as
/// sensitive to genuine deletion: a dropped word still drops that many characters from the
/// multiset, measurably. ~keep
#[cfg(feature = "ocr-pipeline")]
const MIN_OCR_STRUCTURE_HEURISTIC_CHAR_RETENTION: f64 = 1.0;

#[cfg(feature = "ocr-pipeline")]
/// Ligature codepoints count as their letters: the restructured text expands them, and the
/// retention gate would otherwise reject every page that carries one.
fn ocr_structure_heuristic_canonical_chars(text: &str) -> Vec<char> {
    text.chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(|character| match crate::pdf::structure::ligature_letters(character) {
            Some(letters) => letters.chars().collect::<Vec<_>>(),
            None => character.to_lowercase().collect(),
        })
        .collect()
}

/// Fraction of `baseline_text`'s canonical alphanumeric characters (as a multiset) that also
/// appear in `restructured_text`. Mirrors `extractors::image::alphanumeric_token_retention`'s
/// proven shape -- the fix for the same class of loss on the plain-image layout path -- but is
/// reimplemented locally rather than exported: that function is private to `image.rs` and
/// this is only the second call site (`avoid-duplication`: extract after the third). Unlike
/// that word-token version, this compares characters (see the constant's doc comment for why).
#[cfg(feature = "ocr-pipeline")]
pub(super) fn ocr_structure_heuristic_char_retention(restructured_text: &str, baseline_text: &str) -> f64 {
    let baseline_chars = ocr_structure_heuristic_canonical_chars(baseline_text);
    if baseline_chars.is_empty() {
        return 1.0;
    }

    let mut restructured_char_counts = std::collections::HashMap::<char, usize>::new();
    for character in ocr_structure_heuristic_canonical_chars(restructured_text) {
        *restructured_char_counts.entry(character).or_default() += 1;
    }

    let retained = baseline_chars
        .iter()
        .filter(|character| {
            let Some(count) = restructured_char_counts.get_mut(*character) else {
                return false;
            };
            if *count == 0 {
                return false;
            }
            *count -= 1;
            true
        })
        .count();

    retained as f64 / baseline_chars.len() as f64
}

/// Whether `doc` -- built by `extract_document_structure_from_segments` from
/// `segments_from_ocr_pages(pages)` -- actually kept the prose `pages` (and
/// `collected_tables`) carried.
///
/// `segments_from_ocr_pages` harvests `SegmentData` only out of `PdfParagraph.lines`.
/// A bare-text OCR backend with no per-line geometry (the VLM backend never populates
/// `ocr_internal_document` or `ocr_elements` -- see
/// `crate::llm::vlm_ocr::VlmOcrBackend::process_image`) builds its paragraphs via
/// `ocr_text_to_paragraphs`, which carries the page's content in `.text` and leaves
/// `.lines` empty. Every such page therefore contributes zero segments to this
/// heuristic no matter how much prose it holds, so `extract_document_structure_from_segments`
/// reconstructs zero paragraphs for it. Declining here sends the caller to its own
/// `.text`-based fallback assembly instead, which never loses prose this way. The
/// per-paragraph `lines.is_empty()` refusal below is unconditional (not folded into the
/// token check) so a geometry-backed page retaining its prose must not hide a separate
/// bare-text page that contributed no segments.
///
/// Beyond that, the token check below (GH#1622) compares `doc`'s rendered plain text
/// against the *lossless* baseline assembly of the same `pages`/`collected_tables`
/// (`assemble_internal_document`, unconditionally preserved regardless of layout
/// classification -- see `ocr_doc_to_layout_paragraphs` and `layout_classify`'s Picture
/// arm) and requires every baseline token to survive; anything less rejects the
/// heuristic's output entirely so the caller falls back to that same lossless baseline. ~keep
#[cfg(feature = "ocr-pipeline")]
fn restructured_document_retains_prose(
    pages: &[Vec<crate::pdf::structure::types::PdfParagraph>],
    collected_tables: &[crate::types::Table],
    doc: &crate::types::internal::InternalDocument,
) -> bool {
    if pages
        .iter()
        .flatten()
        .any(|paragraph| !paragraph.text.trim().is_empty() && paragraph.lines.is_empty())
    {
        return false;
    }
    let had_prose = pages
        .iter()
        .flatten()
        .any(|paragraph| !paragraph.text.trim().is_empty() || !paragraph.lines.is_empty())
        || collected_tables
            .iter()
            .any(|table| !crate::table_to_markdown(table).trim().is_empty());
    if !had_prose {
        return true;
    }

    let baseline =
        crate::pdf::structure::assemble_internal_document_ref(pages, collected_tables, None, &[], &Default::default());
    let baseline_text = crate::rendering::render_plain(&baseline);
    let restructured_text = restructured_text_with_furniture(doc);
    let retention = ocr_structure_heuristic_char_retention(&restructured_text, &baseline_text);
    let retained = retention >= MIN_OCR_STRUCTURE_HEURISTIC_CHAR_RETENTION;
    if !retained && tracing::enabled!(tracing::Level::DEBUG) {
        let mut kept = std::collections::HashMap::<char, usize>::new();
        for character in ocr_structure_heuristic_canonical_chars(&restructured_text) {
            *kept.entry(character).or_default() += 1;
        }
        let missing: String = ocr_structure_heuristic_canonical_chars(&baseline_text)
            .into_iter()
            .filter(|character| match kept.get_mut(character) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    false
                }
                _ => true,
            })
            .take(64)
            .collect();
        tracing::debug!(
            retention,
            missing = %missing,
            "OCR document-level heading/list heuristic dropped characters; keeping the per-page structure"
        );
    }
    retained
}

/// `doc`'s plain text followed by the text of the page furniture that plain rendering leaves
/// out. The restructuring pass classifies a repeated "Page 3 of 5" line as a running footer,
/// which the lossless baseline keeps as body text; the line is still in the document, so the
/// retention gate must not read it as dropped prose (nougat_005 lost all 22 headings to the
/// footers of pages 2 to 4, exactly the 24 characters the gate reported missing). ~keep
#[cfg(feature = "ocr-pipeline")]
fn restructured_text_with_furniture(doc: &crate::types::internal::InternalDocument) -> String {
    let mut text = crate::rendering::render_plain(doc);
    for element in doc
        .elements
        .iter()
        .filter(|element| !crate::rendering::common::is_body_element(element))
    {
        text.push('\n');
        text.push_str(&element.text);
    }
    text
}

/// Split the single, document-wide [`crate::types::internal::InternalDocument`]
/// [`heuristically_restructured_ocr_pages`] produced back into one per-page document per
/// real OCR'd page number, for [`extract_mixed_ocr_native`].
///
/// That function's per-page `structured_ocr_pages` map is what
/// [`merge_structured_ocr_pages_into_internal_document`] uses to splice each OCR'd page's
/// structure back into the surrounding native document at the right position -- it needs
/// one document per page, not one document spanning every OCR'd page. The combined
/// document's elements/tables/images all carry a real page number (`element.page`,
/// `table.page_number`, `image.page_number`) because the caller pads its `pages` argument
/// to the heuristic out to the *document's* full page count and only populates the slots
/// for actually-OCR'd pages (see the caller), so `extract_document_structure_from_segments`
/// numbers pages 1:1 with real page numbers, not with position in a filtered subset.
///
/// `ElementKind::Table`/`ElementKind::Image` index into the *combined* document's
/// `tables`/`images` vecs; each per-page document gets its own 0-based vecs, so those
/// indices are remapped here. Relationships (e.g. caption associations) are dropped: they
/// index into the combined document's element list, which no longer exists in one piece
/// after this split, matching the pre-existing per-page builders
/// ([`build_mixed_ocr_page_document`], [`build_pipeline_ocr_page_document`]), neither of
/// which carries cross-page relationships either.
///
/// A page in `ocr_page_numbers` that ended up with no elements, tables, or images after
/// the split (e.g. the heuristic dropped an empty page) has no entry in the returned map,
/// mirroring the `None`-means-"nothing structured" contract the caller's pre-existing
/// per-page builders already use.
#[cfg(pdf_ocr)]
pub(super) fn split_document_global_ocr_structure_by_page(
    doc: crate::types::internal::InternalDocument,
    ocr_page_numbers: &[u32],
) -> ahash::AHashMap<u32, crate::types::internal::InternalDocument> {
    use crate::types::internal::ElementKind;

    let mut elements_by_page: ahash::AHashMap<u32, Vec<crate::types::internal::InternalElement>> =
        ahash::AHashMap::new();
    for element in doc.elements {
        if matches!(element.kind, ElementKind::PageBreak) {
            continue;
        }
        if let Some(page) = element.page {
            elements_by_page.entry(page).or_default().push(element);
        }
    }

    let tables = doc.tables;
    let images = doc.images;

    let mut result = ahash::AHashMap::with_capacity(ocr_page_numbers.len());
    for &page_number in ocr_page_numbers {
        let Some(mut elements) = elements_by_page.remove(&page_number) else {
            continue;
        };

        let mut page_tables = Vec::new();
        let mut page_images = Vec::new();
        for element in &mut elements {
            match &mut element.kind {
                ElementKind::Table { table_index } => {
                    if let Some(table) = tables.get(*table_index as usize) {
                        let new_index = page_tables.len() as u32;
                        page_tables.push(table.clone());
                        *table_index = new_index;
                    }
                }
                ElementKind::Image { image_index } => {
                    if let Some(image) = images.get(*image_index as usize) {
                        let new_index = page_images.len() as u32;
                        page_images.push(image.clone());
                        *image_index = new_index;
                    }
                }
                _ => {}
            }
        }

        if elements.is_empty() && page_tables.is_empty() && page_images.is_empty() {
            continue;
        }

        let mut page_doc = crate::types::internal::InternalDocument::new("pdf");
        page_doc.elements = elements;
        page_doc.tables = page_tables;
        page_doc.images = page_images;
        result.insert(page_number, page_doc);
    }
    result
}
/// Convert a TATR-recognized table into the public [`crate::types::Table`],
/// carrying over its `detection_bbox` and assigning a deterministic `table_id`.
///
/// `table_index` is the table's 0-based position in the document's push order
/// (see the caller), so the id is `"table-{table_index + 1}"` — never derived
/// from randomness or wall-clock time, so the same input document always
/// produces the same id. See [`crate::types::Table::table_id`] for the shared
/// scheme doc.
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
pub(super) fn recognized_table_to_public_table(
    recognized: &crate::RecognizedTable,
    page_number: u32,
    table_index: usize,
) -> crate::types::Table {
    crate::types::Table {
        cells: recognized.cells.clone(),
        page_number,
        bounding_box: Some(crate::types::BoundingBox {
            x0: recognized.detection_bbox.x1 as f64,
            y0: recognized.detection_bbox.y1 as f64,
            x1: recognized.detection_bbox.x2 as f64,
            y1: recognized.detection_bbox.y2 as f64,
        }),
        table_id: Some(format!("table-{}", table_index + 1)),
        columns: recognized.cells.first().cloned(),
        cell_styles: Vec::new(),
        has_header: true,
        cell_annotations: Vec::new(),
        ocr_read: Default::default(),
    }
}

#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod public_ocr_handoff_tests {
    use super::*;
    use crate::extraction::derive::{adopt_public_ocr_document, derive_extraction_result};
    use crate::types::document_structure::{AnnotationKind, NodeContent, TextAnnotation};
    use crate::types::internal::{
        ElementKind, InternalDocument, InternalElement, Relationship, RelationshipKind, RelationshipTarget,
    };
    use crate::types::{BoundingBox, ExtractedDocument, ExtractedImage, PageBoundary, Table};

    #[cfg(all(pdf_ocr, feature = "layout-detection"))]
    #[test]
    fn retained_formula_page_rebases_deferred_table_owners_without_plain_text() {
        use crate::types::internal::WithoutTableLines;
        use crate::types::internal_builder::InternalDocumentBuilder;

        let table = Table {
            page_number: 1,
            cells: vec![vec!["Sample".into(), "Amount".into()]],
            bounding_box: Some(BoundingBox {
                x0: 10.0,
                y0: 20.0,
                x1: 40.0,
                y1: 60.0,
            }),
            ocr_read: crate::types::TableOcrRead::recognized_layout(Vec::new()),
            ..Default::default()
        };
        let mut original = InternalDocumentBuilder::new("pdf");
        original.push_table(table.clone(), Some(1), None);

        let mut page = InternalDocumentBuilder::new("pdf");
        page.push_formula("x^2 + y^2", Some(1), None);
        page.push_table(table.clone(), Some(1), None);
        let owner = std::sync::Arc::new(table.clone());
        for text in ["Sample Amount", "Second owned line"] {
            let paragraph = page.push_paragraph(text, Vec::new(), Some(1), None);
            page.note_without_table_lines(paragraph, |element| WithoutTableLines {
                with_lines: element.text.clone(),
                rest: None,
                tables: vec![table.cells.clone()],
                layout_tables: vec![std::sync::Arc::clone(&owner)],
            });
        }
        let mut doc = original.build();
        merge_ocr_page_documents(
            &mut doc,
            &ahash::AHashMap::from([(2, String::new())]),
            &ahash::AHashMap::from([(2, page.build())]),
            true,
        );
        assert_eq!(
            doc.tables.iter().map(|table| table.page_number).collect::<Vec<_>>(),
            [1, 2]
        );
        assert!(
            doc.elements
                .iter()
                .any(|element| matches!(element.kind, ElementKind::Formula) && element.page == Some(2))
        );
        let owners: Vec<_> = doc
            .elements
            .iter()
            .filter_map(|element| element.without_table_lines.as_ref().map(|note| &note.layout_tables[0]))
            .collect();
        assert_eq!(owners.len(), 2);
        assert!(owners.iter().all(|owner| owner.page_number == 2));
        assert!(std::sync::Arc::ptr_eq(owners[0], owners[1]));

        let mut page_one_only = doc.clone();
        page_one_only
            .elements
            .retain(|element| !(element.page == Some(2) && matches!(element.kind, ElementKind::Table { .. })));
        crate::extraction::derive::take_out_table_lines(&mut page_one_only);
        assert!(
            page_one_only
                .elements
                .iter()
                .any(|element| element.text == "Sample Amount"),
            "an identical positioned page-one table cannot own the second page's words"
        );

        crate::extraction::derive::take_out_table_lines(&mut doc);
        assert!(
            doc.elements
                .iter()
                .all(|element| element.text != "Sample Amount" && element.text != "Second owned line")
        );
    }

    const TABLE: &str =
        "<table><tr><td rowspan=\"2\">A</td><td colspan=\"2\">B</td></tr><tr><td>C</td><td>D</td></tr></table>";
    const STALE: &str = "Superseded native page text.";
    const APPENDIX: &str = "Native appendix remains.";

    fn public_result() -> ExtractedDocument {
        let node = |content| serde_json::json!({"content": content, "content_layer": "body"});
        ExtractedDocument {
            content: "OCR opening paragraph.\n\nA B C D\n\nTable caption outside the table.".into(),
            document: Some(
                serde_json::from_value(serde_json::json!({
                    "nodes": [
                        node(serde_json::json!({"node_type": "paragraph", "text": "OCR opening paragraph."})),
                        node(serde_json::json!({"node_type": "raw_block", "format": "html", "content": TABLE})),
                        node(serde_json::json!({"node_type": "paragraph", "text": "Table caption outside the table."}))
                    ],
                    "relationships": [{"source": 2, "target": 1, "kind": "caption"}]
                }))
                .unwrap(),
            ),
            ..Default::default()
        }
    }

    fn adopted_page(
        result: &mut ExtractedDocument,
        margins: crate::pdf::native::text::PageMarginFractions,
    ) -> InternalDocument {
        adopt_public_ocr_document(result, &Default::default()).unwrap();
        let (page, paragraphs) =
            build_mixed_ocr_page_document(result, &Default::default(), 1, 400, 800, 200.0, 400.0, margins).unwrap();
        assert!(
            paragraphs.is_empty(),
            "explicit public nodes must not be offered for paragraph reconstruction"
        );
        page
    }

    fn native_document() -> InternalDocument {
        let mut doc = InternalDocument::new("pdf");
        doc.append_ocr_text = true;
        doc.tables.push(Table {
            cells: vec![vec!["native inventory cell".into()]],
            page_number: 1,
            ..Default::default()
        });
        let nested_ocr = ExtractedDocument {
            content: "OCR opening paragraph.".into(),
            ..Default::default()
        };
        doc.images.push(ExtractedImage {
            image_index: 0,
            page_number: Some(1),
            ocr_result: Some(Box::new(nested_ocr)),
            ..Default::default()
        });
        doc.annotations = Some(vec![
            serde_json::from_value(serde_json::json!({
                "annotation_type": "text", "content": "Native review note", "page_number": 1, "author": "Reviewer"
            }))
            .unwrap(),
        ]);
        doc.push_element(InternalElement::text(ElementKind::Paragraph, STALE, 0).with_page(1));
        doc.push_element(InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0).with_page(1));
        doc.push_element(InternalElement::text(ElementKind::Image { image_index: 0 }, "", 0).with_page(1));
        doc.push_element(InternalElement::text(ElementKind::PageBreak, "", 0));
        let mut appendix = InternalElement::text(ElementKind::Paragraph, APPENDIX, 0).with_page(2);
        appendix.annotations.push(TextAnnotation {
            start: 0,
            end: 6,
            kind: AnnotationKind::Bold,
        });
        doc.push_element(appendix);
        for (source, target) in [(4, 2), (0, 2), (4, 1)] {
            doc.relationships.push(Relationship {
                source,
                target: RelationshipTarget::Index(target),
                kind: RelationshipKind::Caption,
            });
        }
        doc
    }

    fn selected_replacements(text: &str) -> ahash::AHashMap<u32, String> {
        let native_text = format!("{STALE}\n\n{APPENDIX}");
        let boundaries = [
            PageBoundary {
                byte_start: 0,
                byte_end: STALE.len(),
                page_number: 1,
            },
            PageBoundary {
                byte_start: STALE.len() + 2,
                byte_end: native_text.len(),
                page_number: 2,
            },
        ];
        accepted_ocr_page_replacements(
            &native_text,
            &boundaries,
            &ahash::AHashMap::from_iter([(1, text.into())]),
            &Default::default(),
            |_| true,
        )
    }

    #[test]
    fn public_ocr_handoff_selected_hybrid_replaces_flow_but_retains_native_assets_and_surviving_references() {
        let mut native = native_document();
        let assets_before = serde_json::to_value((&native.tables, &native.images, &native.annotations)).unwrap();
        let mut result = public_result();
        let page = adopted_page(&mut result, Default::default());
        let accepted = selected_replacements(&result.content);
        assert!(accepted.contains_key(&1));
        merge_structured_ocr_pages_into_internal_document(
            &mut native,
            &accepted,
            &ahash::AHashMap::from_iter([(1, page)]),
        );
        assert_eq!(
            serde_json::to_value((&native.tables, &native.images, &native.annotations)).unwrap(),
            assets_before
        );
        assert!(
            !native
                .elements
                .iter()
                .any(|element| element.text == STALE || matches!(element.kind, ElementKind::Table { .. }))
        );
        let appendix = native.elements.iter().find(|element| element.text == APPENDIX).unwrap();
        assert_eq!(appendix.annotations.len(), 1);
        assert_eq!(
            native.relationships.len(),
            2,
            "only the surviving native reference and adopted caption remain"
        );
        for relationship in &native.relationships {
            assert!((relationship.source as usize) < native.elements.len());
            let RelationshipTarget::Index(target) = relationship.target else {
                panic!("fixture references must stay resolved");
            };
            assert!((target as usize) < native.elements.len());
        }
        assert!(native.relationships.iter().any(|relationship| {
            let RelationshipTarget::Index(target) = relationship.target else {
                return false;
            };
            native.elements[relationship.source as usize].text == APPENDIX
                && matches!(native.elements[target as usize].kind, ElementKind::Image { .. })
        }));
        let derived = derive_extraction_result(native, true, crate::core::config::OutputFormat::Markdown);
        let markdown = derived
            .formatted_content
            .as_ref()
            .expect("Markdown output must be rendered");
        assert_eq!(markdown.matches(TABLE).count(), 1, "{markdown}");
        assert_eq!(
            markdown.matches("OCR opening paragraph.").count(),
            1,
            "nested image OCR must not render twice"
        );
        assert!(!markdown.contains(STALE) && !markdown.contains("native inventory cell"));
        assert!(markdown.contains("**Native** appendix remains."), "{markdown}");
        assert!(markdown.find(TABLE).unwrap() < markdown.find("Table caption outside").unwrap());
        assert_eq!(derived.tables.len(), 1);
        assert_eq!(derived.images.len(), 1);
        assert_eq!(
            derived.annotations.as_slice()[0].content.as_deref(),
            Some("Native review note")
        );
        let structure = derived.document.unwrap();
        let appendix = structure
            .nodes
            .iter()
            .find(|node| matches!(&node.content, NodeContent::Paragraph { text } if text == APPENDIX))
            .unwrap();
        assert_eq!(
            appendix.annotations,
            vec![TextAnnotation {
                start: 0,
                end: 6,
                kind: AnnotationKind::Bold
            }]
        );
        assert_eq!(structure.relationships.len(), 2);
        assert!(structure.relationships.iter().any(|relationship| matches!(
            structure.nodes[relationship.target.0 as usize].content,
            NodeContent::RawBlock { .. }
        )));
    }

    #[test]
    fn public_ocr_handoff_rejected_page_leaves_native_document_and_assets_unchanged() {
        let mut native = native_document();
        let before = serde_json::to_value(&native).unwrap();
        let rendered_before = crate::rendering::render_markdown(&native);
        let mut result = public_result();
        let mut page = adopted_page(&mut result, Default::default());
        // ~keep Failure injection at the composition boundary, not support for public asset
        // inventories: even an unselected page carrying assets must not leak them.
        page.tables.push(Table {
            cells: vec![vec!["rejected table".into()]],
            ..Default::default()
        });
        page.images.push(ExtractedImage {
            image_index: 0,
            ..Default::default()
        });
        let accepted = selected_replacements("");
        assert!(accepted.is_empty());
        merge_structured_ocr_pages_into_internal_document(
            &mut native,
            &accepted,
            &ahash::AHashMap::from_iter([(1, page)]),
        );
        assert_eq!(serde_json::to_value(&native).unwrap(), before);
        let rendered = crate::rendering::render_markdown(&native);
        assert_eq!(rendered, rendered_before);
        assert!(rendered.contains(STALE));
        assert!(!rendered.contains(TABLE) && !rendered.contains("rejected table"));
    }

    #[test]
    fn public_ocr_handoff_supplied_bboxes_are_filtered_scaled_and_flipped_without_losing_structure() {
        let mut result = public_result();
        let structure = result.document.as_mut().unwrap();
        let mut footer = structure.nodes[0].clone();
        footer.content = NodeContent::Paragraph {
            text: "Bottom margin prose.".into(),
        };
        structure.nodes.push(footer);
        for (node, bbox) in structure.nodes.iter_mut().zip([
            BoundingBox {
                x0: 20.0,
                y0: 0.0,
                x1: 200.0,
                y1: 40.0,
            },
            BoundingBox {
                x0: 80.0,
                y0: 200.0,
                x1: 360.0,
                y1: 400.0,
            },
            BoundingBox {
                x0: 80.0,
                y0: 410.0,
                x1: 360.0,
                y1: 450.0,
            },
            BoundingBox {
                x0: 20.0,
                y0: 760.0,
                x1: 200.0,
                y1: 790.0,
            },
        ]) {
            node.bbox = Some(bbox);
        }
        let page = adopted_page(
            &mut result,
            crate::pdf::native::text::PageMarginFractions { top: 0.1, bottom: 0.1 },
        );
        assert_eq!(page.elements.len(), 2);
        assert!(matches!(page.elements[0].kind, ElementKind::RawBlock));
        assert_eq!(page.elements[0].text, TABLE);
        assert_eq!(
            page.elements[0].bbox,
            Some(BoundingBox {
                x0: 40.0,
                y0: 200.0,
                x1: 180.0,
                y1: 300.0
            })
        );
        assert_eq!(
            page.elements[1].bbox,
            Some(BoundingBox {
                x0: 40.0,
                y0: 175.0,
                x1: 180.0,
                y1: 195.0
            })
        );
        assert!(
            page.processing_warnings.is_empty(),
            "complete supplied geometry must not report a missing-geometry capability"
        );
        assert_eq!(
            page.relationships,
            vec![Relationship {
                source: 1,
                target: RelationshipTarget::Index(0),
                kind: RelationshipKind::Caption
            }]
        );
        assert!(page.elements.iter().all(|element| element.page == Some(1)
            && element.ocr_geometry.is_none()
            && element.ocr_confidence.is_none()));
        assert!(!result.content.contains("OCR opening paragraph.") && !result.content.contains("Bottom margin prose."));
        assert_eq!(crate::rendering::render_markdown(&page).matches(TABLE).count(), 1);
    }

    #[test]
    fn public_ocr_handoff_absent_bboxes_remain_absent_and_report_margin_capability() {
        let mut result = public_result();
        let transcript = result.content.clone();
        let page = adopted_page(
            &mut result,
            crate::pdf::native::text::PageMarginFractions { top: 0.1, bottom: 0.1 },
        );
        assert_eq!(page.elements.len(), 3);
        assert_eq!(result.content, transcript);
        assert!(page.elements.iter().all(|element| element.bbox.is_none()
            && element.ocr_geometry.is_none()
            && element.ocr_confidence.is_none()));
        assert_eq!(page.processing_warnings.len(), 1);
        let warning = ocr_margin_filter_capability_warning();
        assert_eq!(page.processing_warnings[0].source, warning.source);
        assert_eq!(page.processing_warnings[0].message, warning.message);
        assert_eq!(crate::rendering::render_markdown(&page).matches(TABLE).count(), 1);
        assert_eq!(page.relationships.len(), 1);
    }
}

#[cfg(all(test, feature = "ocr-pipeline"))]
mod tests {
    use super::*;
    use crate::pdf::structure::types::PdfParagraph;
    use crate::types::internal::InternalDocument;
    use crate::types::internal_builder::InternalDocumentBuilder;

    /// Labels drawn one letter at a time read as one-letter words and fail the native-text gate on
    /// fragmentation alone, so OCR that keeps a fifth of their letters is a destructive replacement.
    #[test]
    fn destructive_loss_judges_a_page_that_fails_only_on_one_letter_words() {
        let native = "O A K L E A F M A R L O W T E R N W I C K H O L L I S ".repeat(8);
        let thresholds = OcrQualityThresholds::default();
        assert!(evaluate_native_text_for_ocr(&native, Some(1), &thresholds).fallback);

        let read_little = "OAKLEAF MARLOW";
        assert!(destructive_ocr_information_loss(&native, read_little, &thresholds, false).is_some());

        let read_most = native.replace(' ', "");
        assert!(destructive_ocr_information_loss(&native, &read_most, &thresholds, false).is_none());
    }

    /// A wrong-mapped layer in another script beside English prose is judged on the prose, the only
    /// script English OCR can read, so a complete read of the prose is not a destructive replacement.
    #[test]
    fn destructive_loss_counts_only_the_scripts_ocr_read_on_a_fragmented_page() {
        let prose = "The garden club meets every Monday near the old river bridge. ".repeat(4);
        let mapped_over = "α β γ δ ε ζ η θ ι κ λ μ ν ξ ο π ".repeat(40);
        let native = format!("{prose}{mapped_over}");
        let thresholds = OcrQualityThresholds::default();
        assert!(evaluate_native_text_for_ocr(&native, Some(1), &thresholds).fallback);
        assert!(destructive_ocr_information_loss(&native, &prose, &thresholds, false).is_none());
        assert!(destructive_ocr_information_loss(&native, "The garden club", &thresholds, false).is_some());
    }

    /// A page that fails the gate on something other than fragmentation is still not judged.
    #[test]
    fn destructive_loss_does_not_judge_a_page_with_no_alphanumerics() {
        let thresholds = OcrQualityThresholds::default();
        assert!(destructive_ocr_information_loss("- - - - -", "text", &thresholds, false).is_none());
    }

    /// A geometry-backed paragraph (populated `lines`, empty `.text`), matching the shape
    /// `ocr_doc_to_layout_paragraphs` actually produces. `restructured_document_retains_prose`
    /// unconditionally rejects a paragraph that has prose `.text` but empty `.lines` (the
    /// bare-text VLM-backend shape) before it ever reaches the token-retention check this
    /// module adds, so a `.lines`-populated paragraph is what exercises that check.
    fn bare_paragraph(text: &str) -> PdfParagraph {
        let segment = crate::pdf::hierarchy::SegmentData {
            vertical_writing: false,
            text: text.to_string(),
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 12.0,
            font_size: 12.0,
            is_bold: false,
            is_italic: false,
            is_monospace: false,
            baseline_y: 0.0,
            rotation_degrees: 0.0,
            assigned_role: None,
            ocr_heading_spans: None,
            heading_text: None,
            ink_extent: None,
            text_style: None,
            inferred_space_offsets: Vec::new(),
        };
        let line = crate::pdf::structure::types::PdfLine {
            native_scripts: Vec::new(),
            segments: vec![segment],
            baseline_y: Some(0.0),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        };
        PdfParagraph {
            word_count: PdfParagraph::compute_word_count("", std::slice::from_ref(&line)),
            text: String::new(),
            lines: vec![line],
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
        }
    }

    fn doc_with_paragraph(text: &str) -> InternalDocument {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_paragraph(text, vec![], None, None);
        builder.build()
    }

    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn certified_scan_html_rows_require_each_admission_condition() {
        use crate::core::config::OutputFormat;
        use crate::types::ResultFormat;
        use crate::types::internal::MARKDOWN_ROW_LINES_ATTRIBUTE;

        const ROWS: &str = "Item Count\nLibrary 11";
        let mut marked = doc_with_paragraph(ROWS);
        marked.elements[0]
            .attributes
            .get_or_insert_with(Default::default)
            .insert(MARKDOWN_ROW_LINES_ATTRIBUTE.into(), String::new());
        let html = ExtractionConfig {
            output_format: OutputFormat::Html,
            ..Default::default()
        };
        assert_eq!(certified_scan_html_rows(&html, 1, true, &marked), Some(ROWS));

        let mut markdown = html.clone();
        markdown.output_format = OutputFormat::Markdown;
        let mut element_based = html.clone();
        element_based.result_format = ResultFormat::ElementBased;
        let mut structured = html.clone();
        structured.include_document_structure = true;
        for (reason, config, pages, builtin) in [
            ("detached raster", &html, 0, true),
            ("multiple source pages", &html, 2, true),
            ("replacement backend", &html, 1, false),
            ("Markdown renderer", &markdown, 1, true),
            ("element-based result", &element_based, 1, true),
            ("document structure", &structured, 1, true),
        ] {
            assert_eq!(
                certified_scan_html_rows(config, pages, builtin, &marked),
                None,
                "{reason}"
            );
        }

        let unmarked = doc_with_paragraph(ROWS);
        assert_eq!(certified_scan_html_rows(&html, 1, true, &unmarked), None);
        let extra = marked.elements[0].clone();
        marked.push_element(extra);
        assert_eq!(certified_scan_html_rows(&html, 1, true, &marked), None);
    }

    #[cfg(pdf_ocr)]
    #[test]
    fn rebuilt_page_keeps_the_certificate_of_the_page_it_replaces() {
        use crate::types::internal::MARKDOWN_ROW_LINES_ATTRIBUTE;

        const ROWS: &str = "Item Count\nLibrary 11";
        let is_certified = |doc: &InternalDocument| {
            doc.elements[0]
                .attributes
                .as_ref()
                .is_some_and(|attrs| attrs.contains_key(MARKDOWN_ROW_LINES_ATTRIBUTE))
        };
        let mut certified = doc_with_paragraph("Item Count Library 11");
        certify_scan_html_paragraph(&mut certified, ROWS);
        assert!(is_certified(&certified));

        let mut rebuilt = doc_with_paragraph("Item Count Library 11");
        recertify_scan_html_paragraph(&certified, &mut rebuilt);
        assert_eq!(rebuilt.elements[0].text, ROWS);
        assert!(is_certified(&rebuilt));

        let mut rebuilt = doc_with_paragraph("Item Count Library 11");
        recertify_scan_html_paragraph(&doc_with_paragraph(ROWS), &mut rebuilt);
        assert_eq!(rebuilt.elements[0].text, "Item Count Library 11");
        assert!(!is_certified(&rebuilt));

        let mut reworded = doc_with_paragraph("Item Count Library 12");
        recertify_scan_html_paragraph(&certified, &mut reworded);
        assert_eq!(reworded.elements[0].text, "Item Count Library 12");
        assert!(!is_certified(&reworded));
    }

    /// GH#1622, direction 1: a heuristic-restructured document that dropped a word the
    /// lossless baseline carried must be rejected, so the caller falls back to the
    /// lossless assembly and the word is recovered rather than silently lost.
    #[test]
    fn should_reject_restructured_document_that_dropped_a_baseline_word() {
        let pages = vec![vec![bare_paragraph(
            "Site 07 access blocked by washout near ridge trail",
        )]];
        let restructured = doc_with_paragraph("Site 07 access blocked by washout");

        assert!(
            !restructured_document_retains_prose(&pages, &[], &restructured),
            "dropping 'near ridge trail' must be detected and rejected"
        );
    }

    /// GH#1622, direction 2 (negative control against #1616-style duplication): a
    /// restructured document that retains every baseline word exactly once must be
    /// accepted as-is -- proving the gate does not force a spurious fallback (which
    /// would duplicate content) when nothing was lost.
    #[test]
    fn should_accept_restructured_document_that_retains_every_baseline_word_once() {
        let pages = vec![vec![bare_paragraph("Site 07 access blocked by washout")]];
        let restructured = doc_with_paragraph("Site 07 access blocked by washout");

        assert!(
            restructured_document_retains_prose(&pages, &[], &restructured),
            "a fully-retained restructuring must not be rejected"
        );
    }

    /// A table's markdown content counts toward the baseline: text TATR moved out of
    /// plain paragraphs and into a recognized table must not be treated as lost.
    #[test]
    fn should_treat_recognized_table_markdown_as_retained_baseline_text() {
        let pages: Vec<Vec<PdfParagraph>> = vec![vec![]];
        let table = crate::types::Table {
            cells: vec![
                vec!["Samples".to_string(), "Status".to_string()],
                vec!["6".to_string(), "Complete".to_string()],
            ],
            page_number: 1,
            ..Default::default()
        };
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_table(table.clone(), Some(1), None);
        let restructured = builder.build();

        assert!(restructured_document_retains_prose(&pages, &[table], &restructured));
    }

    /// nougat_005: the restructuring pass made each "Page N of 5" line a running footer, which
    /// plain rendering leaves out, and the gate read the five footers as lost prose and
    /// discarded every heading. A footer is still in the document; a dropped word is not.
    #[test]
    fn should_accept_restructured_document_that_moved_a_footer_to_page_furniture() {
        let pages = vec![vec![
            bare_paragraph("Criteria 3.1 packaging"),
            bare_paragraph("Page 3 of 5"),
        ]];
        let mut restructured = doc_with_paragraph("Criteria 3.1 packaging");
        let mut footer = crate::types::internal::InternalElement::text(
            crate::types::internal::ElementKind::Paragraph,
            "Page 3 of 5",
            0,
        );
        footer.layer = crate::types::document_structure::ContentLayer::Footer;
        restructured.push_element(footer.clone());
        assert!(!crate::rendering::render_plain(&restructured).contains("Page 3 of 5"));

        assert!(restructured_document_retains_prose(&pages, &[], &restructured));

        let mut dropped_word = doc_with_paragraph("Criteria 3.1");
        dropped_word.push_element(footer);
        assert!(!restructured_document_retains_prose(&pages, &[], &dropped_word));
    }

    const PROSE: &str = "The origins of word processing can be traced back to the invention of the typewriter \
                         in the mid-19th century, which changed written communication.";

    fn paragraphs(texts: &[&str]) -> InternalDocument {
        let mut builder = InternalDocumentBuilder::new("pdf");
        for text in texts {
            builder.push_paragraph(text, vec![], None, None);
        }
        builder.build()
    }

    fn heading_texts(doc: &InternalDocument) -> Vec<&str> {
        doc.elements
            .iter()
            .filter(|element| matches!(element.kind, crate::types::internal::ElementKind::Heading { level: 2 }))
            .map(|element| element.text.as_str())
            .collect()
    }

    /// multi_page_scanned: OCR line heights give no heading by size, yet each section opens
    /// with a single title-case line.
    #[test]
    fn isolated_title_lines_become_headings_when_type_size_found_none() {
        let mut doc = paragraphs(&[
            "Pre-Digital Era (19th - Early 20th Century)",
            PROSE,
            "The Birth of Word Processing",
            PROSE,
        ]);
        promote_isolated_title_lines(&mut doc);
        assert_eq!(
            heading_texts(&doc),
            [
                "Pre-Digital Era (19th - Early 20th Century)",
                "The Birth of Word Processing"
            ]
        );
    }

    #[test]
    fn sentence_ends_labels_folios_and_running_headers_stay_paragraphs() {
        let mut doc = paragraphs(&[
            "Convenience of Document Creation.",
            PROSE,
            "Workflows:",
            PROSE,
            "Page 3 of 5",
            PROSE,
            "Grekos Restaurant, Regina",
            PROSE,
            "Grekos Restaurant, Regina",
            PROSE,
            "academics, scientists, and engineers",
            PROSE,
            "A Title Before a Short Line",
            "Too short to be prose.",
        ]);
        promote_isolated_title_lines(&mut doc);
        assert!(heading_texts(&doc).is_empty(), "{:?}", heading_texts(&doc));
    }

    fn numbered(builder: &mut InternalDocumentBuilder, label: &str, text: &str) {
        let index = builder.push_list_item(text, true, vec![], None, None);
        builder.set_list_item_source_label(index, label);
    }

    const COMMITMENT: &str = "Your organisation is committed to: Having targets that are specific, timed \
                              and time-based.";

    /// nougat_005: each commitment's level, "4. Leading", sits alone above its sentence and was
    /// read as a one-item ordered list.
    #[test]
    fn a_lone_numbered_line_above_prose_becomes_a_heading_that_keeps_its_number() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_paragraph(
            "Criteria 1.1 PACKAGING SUSTAINABILITY STRATEGY (core)",
            vec![],
            None,
            None,
        );
        numbered(&mut builder, "4.", "Leading");
        builder.push_paragraph(COMMITMENT, vec![], None, None);
        numbered(&mut builder, "2.", "Good progress");
        builder.push_paragraph(COMMITMENT, vec![], None, None);
        let mut doc = builder.build();

        promote_lone_numbered_titles(&mut doc);

        assert_eq!(heading_texts(&doc), ["4. Leading", "2. Good progress"]);
        assert!(
            doc.elements
                .iter()
                .all(|element| element.list_item_source_label().is_none())
        );
    }

    #[test]
    fn real_lists_sentences_and_items_without_prose_after_stay_list_items() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        numbered(&mut builder, "1.", "First finding");
        numbered(&mut builder, "2.", "Second finding");
        builder.push_paragraph(COMMITMENT, vec![], None, None);
        numbered(&mut builder, "3.", "Targets were met.");
        builder.push_paragraph(COMMITMENT, vec![], None, None);
        numbered(&mut builder, "4.", "Leading");
        builder.push_paragraph("Too short to be prose.", vec![], None, None);
        numbered(&mut builder, "5.", "Leading");
        let mut doc = builder.build();

        promote_lone_numbered_titles(&mut doc);

        assert!(heading_texts(&doc).is_empty(), "{:?}", heading_texts(&doc));
    }

    #[test]
    fn a_document_with_size_derived_headings_is_left_alone() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_heading(1, "Report", None, None);
        builder.push_paragraph("The Birth of Word Processing", vec![], None, None);
        builder.push_paragraph(PROSE, vec![], None, None);
        let mut doc = builder.build();
        promote_isolated_title_lines(&mut doc);
        assert!(heading_texts(&doc).is_empty());
    }

    /// A restructured document with no elements at all, compared against a baseline
    /// that had real prose, must be rejected -- the "entire body lost" shape of GH#1622.
    #[test]
    fn should_reject_an_empty_restructured_document_when_baseline_had_prose() {
        let pages = vec![vec![bare_paragraph("This entire page of prose vanished")]];
        let empty = InternalDocumentBuilder::new("pdf").build();

        assert!(!restructured_document_retains_prose(&pages, &[], &empty));
    }

    #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
    #[test]
    fn recognized_table_keeps_its_first_row_as_the_header() {
        let recognized = crate::RecognizedTable {
            detection_bbox: crate::layout::BBox {
                x1: 0.0,
                y1: 0.0,
                x2: 10.0,
                y2: 10.0,
            },
            cells: vec![vec!["h".to_string()], vec!["v".to_string()]],
            markdown: String::new(),
        };
        assert!(recognized_table_to_public_table(&recognized, 1, 0).has_header);
    }
}

#[cfg(all(test, feature = "ocr"))]
#[path = "document/table_grid_geometry_tests.rs"]
mod table_grid_geometry_tests;

#[cfg(all(test, feature = "ocr-pipeline"))]
#[path = "document/source_strip_frame_tests.rs"]
mod source_strip_frame_tests;

#[cfg(all(test, feature = "ocr-pipeline"))]
#[path = "document/band_lines_tests.rs"]
mod band_lines_tests;

#[cfg(all(test, feature = "liter-llm"))]
mod vlm_markdown_page_tests {
    use super::*;

    /// A scanned PDF page read by the VLM backend keeps the structure of its Markdown response:
    /// the page document carries the heading, the list and the table once, in place (#3474).
    #[test]
    fn vlm_markdown_page_keeps_its_structure_on_the_mixed_route() {
        let text = "# MINUTES\n\n- [X] done\n- [ ] open\n\n| Item | Vote |\n|---|---|\n| 1 | Approved |\n\nClosing.";
        let mut result =
            crate::llm::vlm_ocr::build_vlm_result(text.into(), None, &[], vec!["eng".into()], true, None).unwrap();
        assert!(result.tables.is_empty(), "the table travels in the page document");
        let margins = crate::pdf::native::text::PageMarginFractions::default();
        let (page, paragraphs) =
            build_mixed_ocr_page_document(&mut result, &Default::default(), 1, 400, 800, 200.0, 400.0, margins)
                .expect("page document");
        assert!(
            paragraphs.is_empty(),
            "the parsed structure is kept, not rebuilt from the text"
        );
        assert_eq!(page.tables.len(), 1);
        assert_eq!(
            crate::rendering::render_markdown(&page),
            "# MINUTES\n\n- [x] done\n- [ ] open\n\n| Item | Vote |\n| --- | --- |\n| 1 | Approved |\n\nClosing.\n"
        );
    }
    /// A table box a backend placed on its parsed page document (GLM-OCR's paired mode) is in the
    /// processed image's top-left pixels; on the page it is in bottom-left PDF points, like a
    /// backend's public table boxes (GH#1895, #3493).
    #[test]
    fn a_parsed_page_table_box_reaches_bottom_left_page_points() {
        let text = "| Item | Vote |\n|---|---|\n| 1 | Approved |";
        let mut result =
            crate::llm::vlm_ocr::build_vlm_result(text.into(), None, &[], vec!["eng".into()], true, None).unwrap();
        let page_document = result.ocr_internal_document.as_mut().expect("page document");
        page_document.tables[0].bounding_box = Some(crate::types::BoundingBox {
            x0: 40.0,
            y0: 80.0,
            x1: 200.0,
            y1: 160.0,
        });
        let margins = crate::pdf::native::text::PageMarginFractions::default();
        let (page, _) =
            build_mixed_ocr_page_document(&mut result, &Default::default(), 1, 400, 800, 200.0, 400.0, margins)
                .expect("page document");
        assert_eq!(page.tables.len(), 1);
        assert_eq!(
            page.tables[0].bounding_box,
            Some(crate::types::BoundingBox {
                x0: 20.0,
                y0: 320.0,
                x1: 100.0,
                y1: 360.0,
            })
        );
    }
}

#[cfg(all(test, feature = "ocr-pipeline"))]
#[path = "document/band_rule_acceptance_tests.rs"]
mod band_rule_acceptance_tests;
