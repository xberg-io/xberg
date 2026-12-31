//! The automatic OCR route of the native PDF path: the per-page quality gate and the fallbacks it selects.

use ahash::{AHashMap, AHashSet};

#[cfg(ocr_native)]
use super::ink_probe;
#[cfg(all(
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
use super::native_layout_readers_configured;
#[cfg(all(
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
use super::native_routing::NativeOnlyLayoutInputs;
use super::native_routing::{
    NativePageSources, OcrRouteInputs, OcrRoutingState, adopt_mixed_run, read_within_limit, restore_discarded_pages,
};
#[cfg(ocr_native)]
use super::page_model::MixedOcrPages;
use super::page_model::WholePageOcr;
#[cfg(ocr_native)]
use super::picture_layer;
#[cfg(ocr_native)]
use super::unreadable_script;
use super::{
    PageOcrLayoutContext, automatic_page_acceptance_supported, dropped_script_warnings, ensure_pdf_not_cancelled,
    every_page_dropped_script, failed_ocr_fallback_is_total_loss, loses_whole_read, ocr, pages_that_dropped_script,
    run_ocr_with_layout_pages, unmapped_glyphs, whole_document_ocr_hints, with_native_page_acceptance,
};
use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::pdf::native::added_page_work::AddedPageRead;
use crate::types::ExtractionMethod;

struct AutoGate {
    failing_pages: Vec<u32>,
    fallback: bool,
    native_script_pages: Vec<u32>,
    /// Pages whose read proved the text layer wrong: no route may print their layer. ~keep
    refused_layer_pages: Vec<u32>,
    total_chars: usize,
    alnum_ws_chars: usize,
    alnum_ws_ratio: f64,
    #[cfg(ocr_native)]
    probe_reads: Option<std::sync::Arc<ocr::read_reuse::ProbeReads>>,
    #[cfg(ocr_native)]
    picture_candidates: Vec<u32>,
}

/// How much of the automatic route a run takes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum GateScope {
    /// The per-page quality gate, the flagged pages, the script probes and the picture reads.
    Full,
    /// Only the flagged pages of a text layer that holds words. The gate then has no failing page, so a
    /// script probe has nothing to judge, and the flagged pages make it ask for a read, so it never
    /// stops at native text. ~keep
    ProsePictures,
}

pub(super) async fn route_auto_fallback(
    route: &mut OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: String,
    scope: GateScope,
    no_text: &[u32],
) -> Result<(String, ExtractionMethod)> {
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    let flagged = [
        &route.outlined_ocr_pages.sparse_body[..],
        &route.outlined_ocr_pages.margin_only,
        &route.outlined_ocr_pages.long_hidden_layer,
        &route.outlined_ocr_pages.covered_layer,
    ]
    .concat();
    // Only an added page started this run, so a page whose table lost a glyph stays unread, as without that page. ~keep
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    if scope == GateScope::ProsePictures
        && flagged
            .iter()
            .all(|page| route.outlined_ocr_pages.uncovered.contains(page))
    {
        route.tables = &[];
    }
    let (decision, thresholds) = independent_gate_decision(route, &native_text, scope);
    #[cfg(ocr_native)]
    let mut hidden_layers = judge_hidden_layers_first(route, &native_text, &decision).await?;
    let independent = (decision, thresholds);
    let (outcome, gate) = evaluate_auto_gate(route, routing, &native_text, scope, independent, no_text).await?;
    routing.refused_layer_pages = gate.refused_layer_pages.clone();
    let (total_chars, alnum_ws_chars, alnum_ws_ratio) = (gate.total_chars, gate.alnum_ws_chars, gate.alnum_ws_ratio);
    let routed = match outcome {
        ocr::OcrGateOutcome::SkipNonText => {
            tracing::debug!(
                target: "xberg::extractors::pdf",
                alnum_ws_ratio,
                total_chars,
                alnum_ws_chars,
                "Skipping OCR: content is non-textual and pre-rendered structured doc available"
            );
            (native_text, ExtractionMethod::Native)
        }
        ocr::OcrGateOutcome::SkipSubstantive => {
            tracing::debug!(
                target: "xberg::extractors::pdf",
                total_chars,
                alnum_ws_ratio,
                ocr_fallback = gate.fallback,
                "Skipping OCR: pre-rendered structured doc available with substantive native text"
            );
            #[cfg(ocr_native)]
            {
                let probe = probe_hidden_layers(route, &native_text, &hidden_layers.judged, &[]).await?;
                hidden_layers.reads.extend(probe);
            }
            (native_text, ExtractionMethod::Native)
        }
        ocr::OcrGateOutcome::RunFallback => run_whole_document_fallback(route, routing, native_text, &gate).await?,
        ocr::OcrGateOutcome::RunFallbackOnPages(pages) => {
            #[cfg(ocr_native)]
            {
                let probe = probe_hidden_layers(route, &native_text, &hidden_layers.judged, &pages).await?;
                hidden_layers.reads.extend(probe);
            }
            #[cfg(ocr_native)]
            let layer = (!route.outlined_ocr_pages.uncovered.is_empty()
                && scanned_pages(route).any(|page| pages.contains(&page)))
            .then(|| native_text.clone());
            #[cfg(not(ocr_native))]
            let layer = None;
            let selected = run_selected_pages_fallback(route, routing, native_text, &pages, &gate).await?;
            let (routed, probe_layer) = selected.into_route(layer);
            #[cfg(ocr_native)]
            if let Some(layer) = probe_layer {
                let probe =
                    probe_rejected_selected_layers(route, routing, &layer, &hidden_layers.judged, &pages).await?;
                hidden_layers.reads.extend(probe);
            }
            #[cfg(not(ocr_native))]
            let _ = probe_layer;
            routed
        }
        #[cfg(not(ocr_native))]
        ocr::OcrGateOutcome::UseNative => (native_text, ExtractionMethod::Native),
        #[cfg(ocr_native)]
        ocr::OcrGateOutcome::UseNative => {
            let probe = probe_hidden_layers(route, &native_text, &hidden_layers.judged, &[]).await?;
            hidden_layers.reads.extend(probe);
            (native_text, ExtractionMethod::Native)
        }
    };
    // The flagged pages are the only reason for this route: without them no layer is probed. ~keep
    #[cfg(ocr_native)]
    if scope == GateScope::ProsePictures
        && !flagged.is_empty()
        && flagged
            .iter()
            .all(|page| route.outlined_ocr_pages.stopped.contains(page))
    {
        hidden_layers.reads = HiddenLayerReads::default();
    }
    #[cfg(ocr_native)]
    let routed = put_hidden_layer_reads(
        route.boundaries,
        routing,
        routed,
        hidden_layers.reads,
        &route.outlined_ocr_pages.stopped,
    );
    #[cfg(ocr_native)]
    let routed = read_picture_pages(route, routing, routed, &gate).await?;
    Ok(routed)
}

/// The quality gate's verdict on the native text alone. It reads no raster and no page flag, so it
/// runs before the hidden-layer probe and tells the probe which pages the OCR fallback reads anyway.
fn independent_gate_decision(
    route: &OcrRouteInputs<'_>,
    native_text: &str,
    scope: GateScope,
) -> (ocr::OcrFallbackDecision, crate::core::config::OcrQualityThresholds) {
    let (config, pdf_metadata, boundaries) = (route.config, route.pdf_metadata, route.boundaries);
    // Under `Auto`, a PDF with NO native text at all (a scan / missing text layer)
    // must reach OCR even when no explicit `ocr` config was given — the default
    // `ocr: None` ("OCR disabled") otherwise silently discarded the detected scan
    // and returned an empty result (#1338). This is gated on genuinely-absent text
    // a legitimately sparse/short PDF must stay native under a default config, and
    // heuristic quality failures still require an explicit `ocr` config to trigger
    // OCR. An explicit `ocr` config keeps its full per-page gate behavior.
    // `ocr_near_empty_fallback` overrides that derivation in either direction
    // (GH#1752); see `near_empty_ocr_fallback_applies`. ~keep
    let default_ocr_config = config.ocr_or_default();
    let ocr_config: &crate::core::config::OcrConfig = &default_ocr_config;
    let thresholds = ocr_config.effective_thresholds();
    let decision = if scope == GateScope::Full {
        ocr::evaluate_per_page_ocr(
            native_text,
            boundaries,
            pdf_metadata.pdf_specific.page_count,
            &thresholds,
        )
    } else {
        // Under a default config the thin pages are the only pages this run may read. ~keep
        ocr::OcrFallbackDecision {
            stats: ocr::NativeTextStats::default(),
            avg_non_whitespace: 0.0,
            avg_alnum: 0.0,
            fallback: false,
            failing_pages: Vec::new(),
            whole_doc_failure: false,
        }
    };
    (decision, thresholds)
}

/// Whether the fallback that `decision` selects reads `page`: every page when it falls back for the
/// whole document, the failing pages otherwise.
#[cfg(ocr_native)]
fn gate_reads_page(decision: &ocr::OcrFallbackDecision, page: u32) -> bool {
    decision.fallback
        && (decision.whole_doc_failure || decision.failing_pages.is_empty() || decision.failing_pages.contains(&page))
}

async fn evaluate_auto_gate(
    route: &mut OcrRouteInputs<'_>,
    #[cfg_attr(not(ocr_native), allow(unused_variables))] routing: &mut OcrRoutingState,
    native_text: &str,
    scope: GateScope,
    (mut decision, thresholds): (ocr::OcrFallbackDecision, crate::core::config::OcrQualityThresholds),
    no_text: &[u32],
) -> Result<(ocr::OcrGateOutcome, AutoGate)> {
    let boundaries = route.boundaries;
    #[cfg(ocr_native)]
    let mut script = probe_native_script(route, routing, native_text, &mut decision).await?;
    #[cfg(not(ocr_native))]
    let mut script = ScriptProbe {
        native_script_pages: Vec::new(),
        refused_layer_pages: Vec::new(),
    };
    if scope == GateScope::Full {
        union_flagged_pages(
            route,
            &mut decision,
            &mut script.native_script_pages,
            native_text,
            &thresholds,
        );
    } else {
        let has_boundaries = boundaries.is_some_and(|b| !b.is_empty());
        let meta = &route.pdf_metadata.pdf_specific;
        let misread: Vec<_> = meta
            .fabricated_text_pages
            .iter()
            .flatten()
            .chain(meta.implausible_text_pages.iter().flatten())
            .filter(|page| route.outlined_ocr_pages.visible_margin_layers.contains_key(page))
            .copied()
            .collect();
        apply_outlined_pages(
            &mut *route.outlined_ocr_pages,
            &mut decision,
            &mut script.native_script_pages,
            &misread,
            has_boundaries,
        );
    }
    script
        .refused_layer_pages
        .extend(route.outlined_ocr_pages.covered_layer.iter().copied());
    script.refused_layer_pages.sort_unstable();
    script.refused_layer_pages.dedup();
    let outline = &mut *route.outlined_ocr_pages;
    outline
        .band_kept
        .retain(|page| !outline.visible_margin_layers.contains_key(page) || !script.refused_layer_pages.contains(page));
    // Without the page count the document is read page by page, even when every page is read: only that read can
    // leave out an added page, and has the typed text to put back into one read without its native glyphs. ~keep
    let page_count = route.pdf_metadata.pdf_specific.page_count;
    let page_count = page_count.filter(|_| route.outlined_ocr_pages.uncovered.is_empty());
    flag_table_marker_pages(route, &mut decision, page_count);
    flag_no_text_pages(&mut decision, no_text, page_count);
    #[cfg(ocr_native)]
    script
        .picture_candidates
        .retain(|page| !decision.failing_pages.contains(page));

    log_gate_decision(&decision);
    let (total_chars, alnum_ws_chars, alnum_ws_ratio) = native_text_shape(native_text);
    let outcome = gate_outcome(
        route,
        native_text,
        &decision,
        &thresholds,
        (total_chars, alnum_ws_ratio),
    );
    Ok((
        outcome,
        AutoGate {
            failing_pages: decision.failing_pages,
            fallback: decision.fallback,
            native_script_pages: script.native_script_pages,
            refused_layer_pages: script.refused_layer_pages,
            total_chars,
            alnum_ws_chars,
            alnum_ws_ratio,
            #[cfg(ocr_native)]
            probe_reads: script.probe_reads,
            #[cfg(ocr_native)]
            picture_candidates: script.picture_candidates,
        },
    ))
}

/// Adds the pages whose native table cell holds a lost-glyph marker to the pages to read. A table
/// cell missing a digit or a sign is text the page prints and the native table cannot show, at any
/// column and under any header, so the page's read can recover it. ~keep
fn flag_table_marker_pages(
    route: &OcrRouteInputs<'_>,
    decision: &mut ocr::OcrFallbackDecision,
    page_count: Option<u32>,
) {
    let mut pages: Vec<u32> = route
        .tables
        .iter()
        .filter(|table| {
            table
                .cells
                .iter()
                .flatten()
                .any(|cell| cell.chars().any(unmapped_glyphs::is_lost_glyph))
        })
        .map(|table| table.page_number)
        .filter(|page| *page > 0)
        .collect();
    pages.sort_unstable();
    pages.dedup();
    let has_boundaries = route.boundaries.is_some_and(|boundaries| !boundaries.is_empty());
    ocr::apply_flagged_pages(decision, &pages, has_boundaries, page_count);
}

/// Adds the pages whose layer holds no text to the pages to read. A failure of the whole document
/// already reads them, and its own page list stays as it is.
fn flag_no_text_pages(decision: &mut ocr::OcrFallbackDecision, no_text: &[u32], page_count: Option<u32>) {
    if !decision.whole_doc_failure {
        ocr::apply_flagged_pages(decision, no_text, !no_text.is_empty(), page_count);
    }
}

/// The pages the scan detector lists whose text layer holds no text, so the picture is the only source of
/// their words. Empty when the caller switched the near-empty fallback off.
pub(super) fn no_text_pages(
    config: &ExtractionConfig,
    scanned_pages: &[u32],
    boundaries: Option<&[crate::types::PageBoundary]>,
    native_text: &str,
) -> Vec<u32> {
    if config.ocr_near_empty_fallback == Some(false) {
        return Vec::new();
    }
    boundaries
        .unwrap_or(&[])
        .iter()
        .filter(|boundary| scanned_pages.contains(&boundary.page_number))
        .filter(|boundary| {
            native_text
                .get(boundary.byte_start..boundary.byte_end)
                .is_some_and(layer_holds_no_text)
        })
        .map(|boundary| boundary.page_number)
        .collect()
}

/// Whether the layer is text whose letters all turned into one symbol. Letters and digits are under a tenth
/// of the non-whitespace characters, one symbol is at least nine tenths of the others, and the tokens that
/// hold a symbol come in at least eight different lengths, as words do. Tally marks, rows of arrows, sums of
/// operators and tables of dashes fail one of these. A run of four or more equal leader characters is a ruled
/// line of a form and does not count. An empty layer is not judged here: the blank-text route covers it.
pub(crate) fn layer_holds_no_text(layer: &str) -> bool {
    const LEADERS: &str = "._-·…–—=";
    const WORD_LENGTHS: usize = 8;
    let (mut counted, mut alphanumeric) = (0_usize, 0_usize);
    let mut symbols: AHashMap<char, usize> = AHashMap::new();
    let mut lengths: AHashSet<usize> = AHashSet::new();
    for token in layer.split_whitespace() {
        let (mut length, mut holds_symbol) = (0_usize, false);
        let mut rest = token.chars().peekable();
        while let Some(c) = rest.next() {
            let mut run = 1;
            while rest.next_if_eq(&c).is_some() {
                run += 1;
            }
            if run >= 4 && LEADERS.contains(c) {
                continue;
            }
            counted += run;
            length += run;
            if c.is_alphanumeric() {
                alphanumeric += run;
            } else {
                *symbols.entry(c).or_default() += run;
                holds_symbol = true;
            }
        }
        if holds_symbol {
            lengths.insert(length);
        }
    }
    let marks: usize = symbols.values().sum();
    let main = symbols.values().copied().max().unwrap_or(0);
    alphanumeric * 10 < counted && main * 10 >= marks * 9 && lengths.len() >= WORD_LENGTHS
}

struct ScriptProbe {
    native_script_pages: Vec<u32>,
    refused_layer_pages: Vec<u32>,
    #[cfg(ocr_native)]
    probe_reads: Option<std::sync::Arc<ocr::read_reuse::ProbeReads>>,
    #[cfg(ocr_native)]
    picture_candidates: Vec<u32>,
}

#[cfg(ocr_native)]
async fn probe_native_script(
    route: &OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: &str,
    decision: &mut ocr::OcrFallbackDecision,
) -> Result<ScriptProbe> {
    let (content, config, layout_pages, pdf_metadata, boundaries) = (
        route.content,
        route.config,
        route.layout_pages,
        route.pdf_metadata,
        route.boundaries,
    );
    let mut picture_candidates = Vec::new();
    let refused_layer_pages;
    let probe_reads = {
        let layer = unreadable_script::NativeLayer {
            text: native_text,
            boundaries,
            page_count: pdf_metadata.pdf_specific.page_count,
        };
        let ink = ink_probe::contradicted_pages(decision, layer, content, config, layout_pages).await?;
        let reads = ink.reads.filter(|reads| reads.finish(&ink.contradicted));
        picture_candidates.clone_from(&decision.failing_pages);
        crate::core::diagnostics::dedup_extend_warnings(&mut routing.fallback_warnings, ink.warnings);
        crate::core::diagnostics::dedup_extend_warnings(
            &mut routing.fallback_warnings,
            unreadable_script::retain_unreadable_script_pages(decision, layer, content, config, &ink.contradicted),
        );
        refused_layer_pages = ink.refuted;
        reads
    };
    let native_script_pages =
        unreadable_script::native_script_pages(decision, native_text, boundaries, content, config);
    Ok(ScriptProbe {
        native_script_pages,
        refused_layer_pages,
        probe_reads,
        picture_candidates,
    })
}

fn union_flagged_pages(
    route: &mut OcrRouteInputs<'_>,
    decision: &mut ocr::OcrFallbackDecision,
    native_script: &mut Vec<u32>,
    native_text: &str,
    thresholds: &crate::core::config::OcrQualityThresholds,
) {
    let (pdf_metadata, boundaries) = (route.pdf_metadata, route.boundaries);
    let outlined = &mut *route.outlined_ocr_pages;
    let fabricated = pdf_metadata
        .pdf_specific
        .fabricated_text_pages
        .as_deref()
        .unwrap_or(&[]);
    let implausible = pdf_metadata
        .pdf_specific
        .implausible_text_pages
        .as_deref()
        .unwrap_or(&[]);
    // `NativeTextStats`' character-class checks cannot see a font whose mapping
    // legitimately (per the §9.10.2 cascade) resolves to the wrong-but-ordinary
    // letters and punctuation (issue #1667): the text is structurally clean. The
    // provenance signal computed above (issue #1254) is a fact about how the text
    // was derived, not a shape guess, and `ScannedPages` already routes it via
    // `scanned_pages_to_ocr`; `Auto` must consult it too rather than silently
    // discarding it. ~keep
    let has_boundaries = boundaries.is_some_and(|b| !b.is_empty());
    ocr::apply_flagged_pages(
        decision,
        fabricated,
        has_boundaries,
        pdf_metadata.pdf_specific.page_count,
    );

    // A `/ToUnicode` CMap that resolves every glyph to *a* character, but
    // consistently the WRONG one, is file-backed exactly like a correct mapping --
    // `fabricated_text_pages`' provenance check cannot see it either (issue #1696).
    // `record_implausible_text_pages` already computed and merged this into
    // `scanned_pages` above; `Auto` reads it here the same way it reads the
    // provenance signal, so both share one union step. ~keep
    ocr::apply_flagged_pages(
        decision,
        implausible,
        has_boundaries,
        pdf_metadata.pdf_specific.page_count,
    );

    let mut misread: Vec<u32> = fabricated.iter().chain(implausible).copied().collect();
    misread.extend(garbled_script_pages(native_script, native_text, boundaries, thresholds));
    apply_outlined_pages(outlined, decision, native_script, &misread, has_boundaries);
}

/// The pages of `native_script` whose text layer fails a garble check of the OCR gate, such as repeated
/// tokens or fragmented words: those pages fail for more than their size. A layer with no readable
/// text counts as garbled; a page with no page boundary is not listed. ~keep
fn garbled_script_pages(
    native_script: &[u32],
    native_text: &str,
    boundaries: Option<&[crate::types::PageBoundary]>,
    thresholds: &crate::core::config::OcrQualityThresholds,
) -> Vec<u32> {
    native_script
        .iter()
        .copied()
        .filter(|page| {
            boundaries
                .unwrap_or(&[])
                .iter()
                .find(|boundary| boundary.page_number == *page)
                .and_then(|boundary| native_text.get(boundary.byte_start..boundary.byte_end))
                .is_some_and(|layer| !ocr::native_layer_is_clean(layer, thresholds))
        })
        .collect()
}

/// Adds the outline detector's pages to the failing pages. The margin-only pages move into the failing
/// pages and leave the list, so that later reads of the list see only pages that keep their native lines.
///
/// A margin-only page also on `native_script` takes the band rule, not the script rule, and leaves
/// `native_script`: the band keeps its native margin lines and OCR reads its body, so neither is lost.
/// `misread` lists the pages whose text the provenance or plausibility check flags; they keep the script
/// rule.
fn apply_outlined_pages(
    outlined: &mut super::extraction::OutlinedPages,
    decision: &mut ocr::OcrFallbackDecision,
    native_script: &mut Vec<u32>,
    misread: &[u32],
    has_boundaries: bool,
) {
    // A page that already fails is read today with its native glyphs, and stays read that way. ~keep
    let already_read = |page: &u32| decision.whole_doc_failure || decision.failing_pages.contains(page);
    let dropped: Vec<u32> = outlined.uncovered.iter().copied().filter(already_read).collect();
    outlined.uncovered.retain(|page| !dropped.contains(page));
    outlined.textless.retain(|page| !dropped.contains(page));
    outlined.margin_only.retain(|page| !dropped.contains(page));
    let margin_only = std::mem::take(&mut outlined.margin_only);
    let covered = outlined.covered_layer.clone();
    // A page that already fails, such as one with garbled text or an invented font mapping, keeps the
    // checks of an ordinary failing page: the band rule would put its native lines back without them.
    // A page that fails only for its native script is the exception: the script rule would keep the
    // margin lines and drop the OCR body. ~keep
    outlined.band_kept = margin_only
        .iter()
        .copied()
        .filter(|page| {
            if covered.contains(page) {
                return false;
            }
            if outlined.visible_margin_layers.contains_key(page) {
                return !misread.contains(page);
            }
            !decision.failing_pages.contains(page) || (native_script.contains(page) && !misread.contains(page))
        })
        .collect();
    native_script.retain(|page| !outlined.band_kept.contains(page) && !covered.contains(page));
    // A covered native layer is not content of the page: the OCR read replaces it with no native line
    // kept, and the layer is refused so neither a whole-document read nor a selected one prints it. ~keep
    ocr::apply_flagged_pages(decision, &covered, has_boundaries, None);
    if decision.whole_doc_failure {
        outlined.sparse_body.clear();
    } else {
        outlined
            .sparse_body
            .retain(|page| !decision.failing_pages.contains(page) && !covered.contains(page));
        // Keep the selected-page acceptance check even when every page qualifies. ~keep
        ocr::apply_flagged_pages(decision, &outlined.sparse_body, has_boundaries, None);
        // A page with only margin text is an ordinary failing page: OCR replaces it without the
        // keep-every-native-line check that the sparse-body pages carry. ~keep
        ocr::apply_flagged_pages(decision, &margin_only, has_boundaries, None);
    }
}

fn log_gate_decision(decision: &ocr::OcrFallbackDecision) {
    tracing::debug!(
        target: "xberg::pdf::ocr",
        fallback = decision.fallback,
        non_whitespace = decision.stats.non_whitespace,
        alnum = decision.stats.alnum,
        meaningful_words = decision.stats.meaningful_words,
        avg_non_whitespace = decision.avg_non_whitespace,
        avg_alnum = decision.avg_alnum,
        alnum_ratio = decision.stats.alnum_ratio,
        fragmented_word_ratio = decision.stats.fragmented_word_ratio,
        avg_word_length = decision.stats.avg_word_length,
        word_count = decision.stats.word_count,
        consecutive_repeat_ratio = decision.stats.consecutive_repeat_ratio,
        "per-page OCR gate decision",
    );
}

fn native_text_shape(native_text: &str) -> (usize, usize, f64) {
    let total_chars = native_text.chars().count();
    let alnum_ws_chars = native_text
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .count();
    let alnum_ws_ratio = if total_chars > 0 {
        alnum_ws_chars as f64 / total_chars as f64
    } else {
        1.0
    };

    (total_chars, alnum_ws_chars, alnum_ws_ratio)
}

/// The gate's outcome, with a read of the whole document turned into page reads where page acceptance applies.
fn gate_outcome(
    route: &OcrRouteInputs<'_>,
    native_text: &str,
    decision: &ocr::OcrFallbackDecision,
    thresholds: &crate::core::config::OcrQualityThresholds,
    (total_chars, alnum_ws_ratio): (usize, f64),
) -> ocr::OcrGateOutcome {
    let (config, pdf_metadata, boundaries) = (route.config, route.pdf_metadata, route.boundaries);
    let outcome = ocr::evaluate_ocr_skip_gate(
        route.has_pre_rendered_doc,
        total_chars,
        alnum_ws_ratio,
        decision,
        thresholds,
    );
    if automatic_page_acceptance_supported(config) {
        with_native_page_acceptance(
            outcome,
            &decision.failing_pages,
            boundaries,
            native_text,
            pdf_metadata.pdf_specific.page_count,
            pdf_metadata
                .pdf_specific
                .fabricated_text_pages
                .as_deref()
                .unwrap_or(&[]),
        )
    } else {
        outcome
    }
}

async fn run_whole_document_fallback(
    route: &mut OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: String,
    gate: &AutoGate,
) -> Result<(String, ExtractionMethod)> {
    #[cfg(all(
        feature = "layout-detection",
        any(feature = "formula-recognition", feature = "liter-llm")
    ))]
    let mut held_markdown_inputs = hold_markdown_inputs(route, gate);
    let whole_read = read_whole_document(route, gate, &native_text).await;
    let retried = retry_dropped_script_pages(route, routing, &native_text, gate, &whole_read).await?;
    #[cfg(all(
        feature = "layout-detection",
        any(feature = "formula-recognition", feature = "liter-llm")
    ))]
    if retried.is_some() {
        *route.layout.native_only = route.layout.native_only.take().or(held_markdown_inputs.take());
    } else {
        drop(route.layout.native_only.take());
        drop(held_markdown_inputs.take());
    }
    if let Some(retried) = retried {
        Ok(retried)
    } else {
        settle_whole_read(route, routing, native_text, gate, whole_read)
    }
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
type HeldMarkdownInputs = Option<NativeOnlyLayoutInputs>;

#[cfg(all(
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
fn hold_markdown_inputs(route: &mut OcrRouteInputs<'_>, gate: &AutoGate) -> HeldMarkdownInputs {
    let config = route.config;
    // With marked pages the retry below may keep some pages native, and the formula and
    // region-VLM stages read their rasters, so the inputs are held until the retry is
    // decided. The whole read consumes the reusable Markdown inputs, so a clone is held
    // when a native reader is configured; the clone holds every page raster a second time
    // until the retry is decided. ~keep
    if gate.native_script_pages.is_empty() {
        drop(route.layout.native_only.take());
        None
    } else if route.layout.native_only.is_none() && native_layout_readers_configured(config) {
        Some(route.layout.clone_for_native_reads())
    } else {
        None
    }
}

async fn read_whole_document(
    route: &mut OcrRouteInputs<'_>,
    #[cfg_attr(not(ocr_native), allow(unused_variables))] gate: &AutoGate,
    native_text: &str,
) -> ocr::OcrRunResult<WholePageOcr> {
    let (content, config, path, layout_pages) = (route.content, route.config, route.path, route.layout_pages);
    // `images.run_ocr_on_images` controls whether extracted images are
    // separately OCR'd (`core/pipeline/mod.rs`); it does not gate this
    // document-level page OCR fallback. Reading it here made any
    // `ImageExtractionConfig` (whose `run_ocr_on_images` defaults to `true`)
    // silently suppress page OCR on scanned PDFs, leaving `pages[].content`
    // empty (#1576). `RunFallbackOnPages` below has never read this field;
    // this now matches it. ~keep
    #[cfg(ocr_native)]
    let release_reads = gate
        .probe_reads
        .as_ref()
        .and_then(|reads| reads.release_after_final_read());
    let hints = whole_read_hints(route, gate, native_text);
    let whole_read = run_ocr_with_layout_pages(
        content,
        config,
        path,
        PageOcrLayoutContext {
            pages: layout_pages,
            #[cfg(feature = "layout-detection")]
            rendered_layout_pages: std::mem::take(route.layout.rendered_pages),
            hints,
        },
        #[cfg(feature = "layout-detection")]
        route.layout.images.take(),
        #[cfg(feature = "layout-detection")]
        route.layout.detections.take(),
        #[cfg(feature = "layout-detection")]
        route.layout.acceleration_override.take(),
    )
    .await;
    #[cfg(ocr_native)]
    drop(release_reads);
    whole_read
}

/// The hints of the whole-document read. The margin-only pages that keep their native band lines come
/// from the route itself, so no caller can hand the read another list.
fn whole_read_hints(route: &OcrRouteInputs<'_>, gate: &AutoGate, native_text: &str) -> Option<ocr::PageOcrHints> {
    #[allow(unused_mut)]
    let mut hints = whole_document_ocr_hints(
        route.pdf_metadata,
        native_text,
        route.boundaries,
        route.config,
        &route.outlined_ocr_pages.band_kept,
    );
    let outline = &*route.outlined_ocr_pages;
    if let Some(hints) = &mut hints
        && !outline.visible_margin_layers.is_empty()
    {
        let mut layers = hints
            .native_page_layers
            .take()
            .map_or_else(Default::default, std::sync::Arc::unwrap_or_clone);
        for (&page, layer) in &outline.visible_margin_layers {
            if outline.band_kept.contains(&page) && !gate.refused_layer_pages.contains(&page) {
                layers.insert(page, layer.clone());
                hints.visible_margin_pages.push(page);
            }
        }
        hints.native_page_layers = Some(std::sync::Arc::new(layers));
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        if hints.visible_margin_pages.contains(&1) {
            hints.single_native_type0_page = None;
        }
    }
    if !gate.refused_layer_pages.is_empty()
        && let Some(hints) = &mut hints
    {
        hints.native_page_layers =
            ocr::layers_without_refused(hints.native_page_layers.take(), &gate.refused_layer_pages);
        // Set only for a one-page document, so a refused page is that page. ~keep
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        {
            hints.single_native_type0_page = None;
        }
    }
    #[cfg(ocr_native)]
    if let Some(reads) = &gate.probe_reads {
        hints.get_or_insert_with(Default::default).probe_reads = Some(std::sync::Arc::clone(reads));
    }
    hints
}

async fn retry_dropped_script_pages(
    route: &OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: &str,
    gate: &AutoGate,
    whole_read: &ocr::OcrRunResult<WholePageOcr>,
) -> Result<Option<(String, ExtractionMethod)>> {
    let (config, boundaries) = (route.config, route.boundaries);
    // Some marked pages lost their script to the whole read while others did not
    // (a scan beside a native page): the pages go through the per-page route, which
    // keeps the native text of the marked ones. That is a second OCR run over the
    // document, and the per-page route reports its own warnings and page failures, so
    // those of the discarded whole read are dropped with it. When the retry fails the
    // whole read stays the fallback. ~keep
    let dropped_pages = dropped_script_pages(gate, native_text, whole_read, boundaries);
    let targeted_retry = targeted_script_retry(route, native_text, gate, &dropped_pages).await;
    let retried = match targeted_retry {
        Some(Ok(mixed_run)) => {
            settle_targeted_retry(routing, mixed_run, whole_read, &dropped_pages, &gate.failing_pages)
        }
        Some(Err(error @ crate::XbergError::Cancelled)) => return Err(error),
        Some(Err(error)) => {
            tracing::warn!(
                target: "xberg::extractors::pdf",
                error = %error.pdf_ocr_trace_category(),
                failing_pages = ?gate.failing_pages,
                "Targeted OCR of the pages that dropped their native script failed; \
                using the whole-document read"
            );
            ensure_pdf_not_cancelled(config)?;
            routing.fallback_warnings.push(crate::types::ProcessingWarning {
                source: std::borrow::Cow::Borrowed("ocr"),
                message: std::borrow::Cow::Owned(format!(
                    "Pages {dropped_pages:?} are in a script that the OCR read did not produce, \
                                     and the targeted OCR that keeps their native text failed ({error}); \
                                     their native text was replaced by the whole-document OCR read."
                )),
            });
            None
        }
        None => None,
    };
    Ok(retried)
}

/// Adopts the targeted retry, or returns `None` when the whole read must be used. Both runs were
/// billed, so the usage of the run that is not used is kept too.
fn settle_targeted_retry(
    routing: &mut OcrRoutingState,
    mixed_run: ocr::MixedOcrRun,
    whole_read: &ocr::OcrRunResult<WholePageOcr>,
    dropped_pages: &[u32],
    failing_pages: &[u32],
) -> Option<(String, ExtractionMethod)> {
    // A page the retry could not read that the whole read did read would come out
    // empty, so the retry is discarded and the whole read used. ~keep
    let whole_read_pages = whole_read.as_ref().ok().map(|read| read.page_texts.as_slice());
    let retry_page_failures = mixed_run.pages.page_failures.as_slice();
    if loses_whole_read(whole_read_pages, retry_page_failures, dropped_pages) {
        tracing::warn!(
            target: "xberg::extractors::pdf",
            failing_pages = ?failing_pages,
            "Targeted OCR could not read a page the whole-document read had read; \
            using the whole-document read"
        );
        routing.fallback_warnings.push(crate::types::ProcessingWarning {
            source: std::borrow::Cow::Borrowed("ocr"),
            message: std::borrow::Cow::Owned(format!(
                "Pages {dropped_pages:?} are in a script that the OCR read did not \
                 produce, and the targeted OCR that keeps their native text could not \
                 read every other page; their native text was replaced by the \
                 whole-document OCR read."
            )),
        });
        routing.llm_usage.extend(mixed_run.pages.llm_usage);
        None
    } else {
        let adopted = adopt_mixed_run(routing, mixed_run);
        if let Ok(read) = whole_read {
            routing.llm_usage.extend_from_slice(&read.llm_usage);
        }
        Some(adopted)
    }
}

fn dropped_script_pages(
    gate: &AutoGate,
    native_text: &str,
    whole_read: &ocr::OcrRunResult<WholePageOcr>,
    boundaries: Option<&[crate::types::PageBoundary]>,
) -> Vec<u32> {
    match (whole_read, boundaries) {
        (Ok(read), Some(bounds)) if !bounds.is_empty() => {
            let read_pages = &read.page_texts;
            if every_page_dropped_script(&gate.native_script_pages, native_text, Some(bounds), read_pages) {
                Vec::new()
            } else {
                pages_that_dropped_script(&gate.native_script_pages, native_text, Some(bounds), read_pages)
            }
        }
        _ => Vec::new(),
    }
}

async fn targeted_script_retry(
    route: &OcrRouteInputs<'_>,
    native_text: &str,
    gate: &AutoGate,
    dropped_pages: &[u32],
) -> Option<crate::Result<ocr::MixedOcrRun>> {
    let (content, config, layout_pages, pdf_metadata, boundaries) = (
        route.content,
        route.config,
        route.layout_pages,
        route.pdf_metadata,
        route.boundaries,
    );
    let outlined_ocr_pages = &route.outlined_ocr_pages.sparse_body;
    let band_kept = &route.outlined_ocr_pages.band_kept;
    let textless = &route.outlined_ocr_pages.textless;
    let partial_script_drop = !dropped_pages.is_empty();
    match boundaries {
        Some(bounds) if partial_script_drop => Some(
            ocr::extract_mixed_ocr_native_with_band_pages(
                native_text,
                bounds,
                (
                    &gate.failing_pages,
                    pdf_metadata
                        .pdf_specific
                        .fabricated_text_pages
                        .as_deref()
                        .unwrap_or(&[]),
                ),
                content,
                config,
                layout_pages,
                ocr::NativeKeptPages {
                    preserve_native: outlined_ocr_pages,
                    native_script: &gate.native_script_pages,
                    band_kept,
                    textless,
                    visible_margin_layers: Some(&route.outlined_ocr_pages.visible_margin_layers),
                    refused_layer: &gate.refused_layer_pages,
                },
            )
            .await,
        ),
        _ => None,
    }
}

fn settle_whole_read(
    route: &OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: String,
    gate: &AutoGate,
    whole_read: ocr::OcrRunResult<WholePageOcr>,
) -> Result<(String, ExtractionMethod)> {
    let (config, pdf_metadata, boundaries) = (route.config, route.pdf_metadata, route.boundaries);
    match whole_read {
        Ok(read)
            if !every_page_dropped_script(&gate.native_script_pages, &native_text, boundaries, &read.page_texts) =>
        {
            Ok(adopt_whole_read(
                routing,
                route.page_sources(),
                pdf_metadata,
                native_text,
                read,
                &gate.refused_layer_pages,
            ))
        }
        Ok(read) => Ok(discard_whole_read(routing, boundaries, native_text, gate, read)),
        Err(failed_run) => {
            if matches!(failed_run.error, crate::XbergError::Cancelled) {
                return Err(failed_run.error);
            }
            tracing::warn!(
                target: "xberg::extractors::pdf",
                error = %failed_run.error.pdf_ocr_trace_category(),
                "OCR fallback failed; using native text extraction result"
            );
            if failed_ocr_fallback_is_total_loss(&native_text) {
                return Err(failed_run.error);
            }
            if ensure_pdf_not_cancelled(config).is_ok() {
                routing.page_failures.extend(ocr::failed_run_page_failures(
                    &failed_run,
                    pdf_metadata.pdf_specific.page_count.unwrap_or(0),
                    &native_text,
                    boundaries.unwrap_or(&[]),
                ));
            }
            if let Some(warning) =
                unmapped_glyphs::unrecovered_page_glyph_warning(1, failed_run.unrecovered_glyphs_on_page_one)
            {
                crate::core::diagnostics::push_warning_deduped(&mut routing.fallback_warnings, warning);
            }
            if let Some(refusal) = failed_run.vlm_escalation_refusal.as_deref() {
                routing.fallback_warnings.push(crate::types::ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("ocr_pipeline"),
                    message: std::borrow::Cow::Owned(refusal.to_owned()),
                });
            }
            let e = &failed_run.error;
            routing.fallback_warnings.push(crate::types::ProcessingWarning {
                source: std::borrow::Cow::Borrowed("ocr"),
                message: std::borrow::Cow::Owned(format!(
                    "OCR fallback failed ({e}); returning native text that was below the \
                                         quality threshold which triggered OCR. Extracted content may be empty \
                                         or incomplete."
                )),
            });
            Ok((native_text, ExtractionMethod::Native))
        }
    }
}

fn adopt_whole_read(
    routing: &mut OcrRoutingState,
    sources: NativePageSources<'_>,
    pdf_metadata: &crate::pdf::metadata::PdfExtractionMetadata,
    native_text: String,
    read: WholePageOcr,
    refused_layer_pages: &[u32],
) -> (String, ExtractionMethod) {
    let WholePageOcr {
        text: mut ocr_text,
        tables: ocr_tbls,
        elements: ocr_elems,
        document: mut ocr_doc,
        llm_usage,
        page_texts: ocr_pts,
        page_rasters: ocr_rstrs,
        formulas,
        preprocessing_by_page: preprocessing,
        confidence_by_page: page_ocr_confidence,
        layout_gate_audit: gate_audit,
        layout_warning,
        layout_render_warnings: layout_glyph_drop_warnings,
        discarded_visible_native_page,
    } = read;
    routing.llm_usage.extend(llm_usage);
    if let Some(warning) = layout_warning {
        crate::core::diagnostics::push_warning_deduped(&mut routing.fallback_warnings, warning);
    }
    for warning in layout_glyph_drop_warnings {
        crate::core::diagnostics::push_warning_deduped(&mut routing.fallback_warnings, warning);
    }
    // A blank OCR read replaces nothing: keeping the native page text matches the mixed
    // route's blank-page rejection and the forced route's restore of discarded reads. Page
    // rasters carry no text, so they do not make a read any less blank. ~keep
    let ocr_read_is_blank = !ocr_pts.is_empty()
        && ocr_pts.iter().all(|text| text.trim().is_empty())
        && ocr_tbls.is_empty()
        && ocr_elems.is_empty()
        && formulas.is_empty();
    // A check that is switched off flags no page.
    let specific = &pdf_metadata.pdf_specific;
    let untrusted_pages: Vec<u32> = [&specific.fabricated_text_pages, &specific.implausible_text_pages]
        .into_iter()
        .flatten()
        .flatten()
        .chain(refused_layer_pages)
        .copied()
        .collect();
    let preserve_native_after_discard = (discarded_visible_native_page || ocr_read_is_blank)
        && !super::native_text_holds_no_content(&native_text)
        && untrusted_pages.is_empty();
    if preserve_native_after_discard {
        if let Some(warning) = unmapped_glyphs::unrecovered_page_glyph_warning(
            1,
            native_text.matches(unmapped_glyphs::is_lost_glyph).count(),
        ) {
            crate::core::diagnostics::push_warning_deduped(&mut routing.fallback_warnings, warning);
        }
        let (warnings, failures) = ocr_doc
            .map(|doc| (doc.processing_warnings, doc.ocr_page_failures))
            .unwrap_or_default();
        crate::core::diagnostics::dedup_extend_warnings(&mut routing.fallback_warnings, warnings);
        routing.page_failures.extend(failures);
        routing.page_rasters = ocr_rstrs;
        (native_text, ExtractionMethod::Native)
    } else {
        restore_discarded_pages(
            sources,
            &untrusted_pages,
            routing,
            &native_text,
            &mut ocr_text,
            &mut ocr_doc,
            &ocr_pts,
        );
        routing.layout_gate_audit = gate_audit;
        routing.tables = ocr_tbls;
        routing.elements = ocr_elems;
        routing.internal_doc = ocr_doc;
        routing.page_texts = Some(ocr_pts);
        routing.page_rasters = ocr_rstrs;
        routing.formulas = formulas;
        routing.preprocessing_by_page = preprocessing;
        routing.confidence_by_page = page_ocr_confidence;
        (ocr_text, ExtractionMethod::Ocr)
    }
}

fn discard_whole_read(
    routing: &mut OcrRoutingState,
    boundaries: Option<&[crate::types::PageBoundary]>,
    native_text: String,
    gate: &AutoGate,
    read: WholePageOcr,
) -> (String, ExtractionMethod) {
    let WholePageOcr {
        document: ocr_doc,
        llm_usage,
        ..
    } = read;
    routing.llm_usage.extend(llm_usage);
    let (warnings, failures) = ocr_doc
        .map(|doc| (doc.processing_warnings, doc.ocr_page_failures))
        .unwrap_or_default();
    // The discarded read's text is not in the result: its failures were not
    // recovered by it, and layout inputs go with it, as in the sibling arms.
    // Its requests were billed, so their usage stays.
    crate::core::diagnostics::dedup_extend_warnings(
        &mut routing.fallback_warnings,
        warnings
            .into_iter()
            .filter(|warning| !warning.message.contains("was recovered from"))
            .collect(),
    );
    routing
        .page_failures
        .extend(failures.into_iter().map(|failure| crate::types::OcrPageFailure {
            recovered: false,
            ..failure
        }));
    crate::core::diagnostics::dedup_extend_warnings(
        &mut routing.fallback_warnings,
        dropped_script_warnings(&gate.native_script_pages, &native_text, boundaries),
    );
    (native_text, ExtractionMethod::Native)
}

enum SelectedPagesRead {
    Completed((String, ExtractionMethod)),
    TimedOut(String),
}

impl SelectedPagesRead {
    fn into_route(self, probe_layer: Option<String>) -> ((String, ExtractionMethod), Option<String>) {
        match self {
            Self::Completed(routed) => (routed, probe_layer),
            Self::TimedOut(native_text) => ((native_text, ExtractionMethod::Native), None),
        }
    }
}

async fn run_selected_pages_fallback(
    route: &mut OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: String,
    pages: &[u32],
    gate: &AutoGate,
) -> Result<SelectedPagesRead> {
    match route.boundaries {
        Some(bounds) if !bounds.is_empty() => {
            run_selected_pages(route, routing, native_text, (bounds, pages), gate).await
        }
        _ => selected_pages_without_boundaries(routing, native_text, pages).map(SelectedPagesRead::Completed),
    }
}

async fn run_selected_pages(
    route: &mut OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: String,
    (bounds, pages): (&[crate::types::PageBoundary], &[u32]),
    gate: &AutoGate,
) -> Result<SelectedPagesRead> {
    let work = route.config.runtime.added_page_work.clone();
    let limited = work.map(|work| work.read(&route.outlined_ocr_pages.uncovered));
    let run = run_targeted_pages_ocr(route, gate, &native_text, bounds, pages);
    // The checks of the other routes leave these pages native, so only their read gives way to the limit. ~keep
    let added = &route.outlined_ocr_pages.uncovered;
    let run = if pages.iter().all(|page| added.contains(page)) {
        read_within_limit(route.config, routing, pages.len(), run).await
    } else {
        Some(run.await)
    };
    let stopped = limited.map(AddedPageRead::stopped).unwrap_or_default();
    route.outlined_ocr_pages.leave_out(&stopped);
    let pages: Vec<u32> = pages.iter().copied().filter(|page| !stopped.contains(page)).collect();
    finish_selected_pages_read(routing, native_text, bounds, &pages, run)
}

fn finish_selected_pages_read(
    routing: &mut OcrRoutingState,
    native_text: String,
    bounds: &[crate::types::PageBoundary],
    pages: &[u32],
    run: Option<Result<ocr::MixedOcrRun>>,
) -> Result<SelectedPagesRead> {
    let Some(run) = run else {
        return Ok(SelectedPagesRead::TimedOut(native_text));
    };
    if pages.is_empty() && !matches!(run, Err(crate::XbergError::Cancelled)) {
        return Ok(SelectedPagesRead::Completed((native_text, ExtractionMethod::Native)));
    }
    match run {
        Ok(mixed_run) => Ok(SelectedPagesRead::Completed(adopt_mixed_run(routing, mixed_run))),
        Err(e @ crate::XbergError::Cancelled) => Err(e),
        Err(e @ crate::XbergError::Timeout { .. }) => selected_pages_failed(routing, native_text, bounds, pages, e)
            .map(|(text, _)| SelectedPagesRead::TimedOut(text)),
        Err(e) => selected_pages_failed(routing, native_text, bounds, pages, e).map(SelectedPagesRead::Completed),
    }
}

async fn run_targeted_pages_ocr(
    route: &OcrRouteInputs<'_>,
    gate: &AutoGate,
    native_text: &str,
    bounds: &[crate::types::PageBoundary],
    pages: &[u32],
) -> crate::Result<ocr::MixedOcrRun> {
    let (content, config, layout_pages, pdf_metadata) =
        (route.content, route.config, route.layout_pages, route.pdf_metadata);
    let outlined_ocr_pages = &route.outlined_ocr_pages.sparse_body;
    let band_kept = &route.outlined_ocr_pages.band_kept;
    let textless = &route.outlined_ocr_pages.textless;
    let fabricated_text_pages = pdf_metadata
        .pdf_specific
        .fabricated_text_pages
        .as_deref()
        .unwrap_or(&[]);
    #[cfg(all(feature = "layout-detection", feature = "ocr", not(target_arch = "wasm32")))]
    let has_native_layout = route.layout.images.is_some() && route.layout.detections.is_some();
    #[cfg(all(feature = "layout-detection", feature = "ocr", not(target_arch = "wasm32")))]
    let native_prepared_layout = if has_native_layout {
        route
            .layout
            .images
            .as_deref()
            .zip(route.layout.detections.as_deref())
            .and_then(|(images, detections)| ocr::prepare_layout_inputs_for_pages(images, detections, pages))
    } else {
        None
    };
    #[cfg(all(feature = "layout-detection", feature = "ocr", not(target_arch = "wasm32")))]
    let prepared_layout_inputs = if has_native_layout {
        native_prepared_layout.as_ref()
    } else {
        route.probe_layout_inputs.as_ref()
    };
    #[cfg(ocr_native)]
    let selected_run = ocr::extract_mixed_ocr_native_with_probe_reads(
        native_text,
        bounds,
        (pages, fabricated_text_pages),
        content,
        config,
        layout_pages,
        #[cfg(all(feature = "layout-detection", feature = "ocr", not(target_arch = "wasm32")))]
        prepared_layout_inputs,
        (
            ocr::NativeKeptPages {
                preserve_native: outlined_ocr_pages,
                native_script: &gate.native_script_pages,
                band_kept,
                textless,
                visible_margin_layers: Some(&route.outlined_ocr_pages.visible_margin_layers),
                refused_layer: &gate.refused_layer_pages,
            },
            gate.probe_reads.clone(),
        ),
    )
    .await;
    #[cfg(not(ocr_native))]
    let selected_run = ocr::extract_mixed_ocr_native_with_band_pages(
        native_text,
        bounds,
        (pages, fabricated_text_pages),
        content,
        config,
        layout_pages,
        ocr::NativeKeptPages {
            preserve_native: outlined_ocr_pages,
            native_script: &gate.native_script_pages,
            band_kept,
            textless,
            visible_margin_layers: Some(&route.outlined_ocr_pages.visible_margin_layers),
            refused_layer: &gate.refused_layer_pages,
        },
    )
    .await;
    selected_run
}

pub(super) fn selected_pages_failed(
    routing: &mut OcrRoutingState,
    native_text: String,
    bounds: &[crate::types::PageBoundary],
    pages: &[u32],
    e: crate::XbergError,
) -> Result<(String, ExtractionMethod)> {
    tracing::warn!(
        target: "xberg::extractors::pdf",
        error = %e.pdf_ocr_trace_category(),
        failing_pages = ?pages,
        "Targeted OCR fallback failed; using native text extraction result"
    );
    if failed_ocr_fallback_is_total_loss(&native_text) {
        return Err(e);
    }
    routing
        .page_failures
        .extend(ocr::route_level_ocr_page_failures(pages, &e, &native_text, bounds));
    routing.fallback_warnings.push(crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("ocr"),
        message: std::borrow::Cow::Owned(format!(
            "Targeted OCR fallback failed ({e}) for pages {pages:?}; those pages \
                                 retain native text that was below the OCR-trigger quality threshold \
                                 and may be empty or incomplete."
        )),
    });
    Ok((native_text, ExtractionMethod::Native))
}

fn selected_pages_without_boundaries(
    routing: &mut OcrRoutingState,
    native_text: String,
    pages: &[u32],
) -> Result<(String, ExtractionMethod)> {
    tracing::warn!(
        target: "xberg::extractors::pdf",
        failing_pages = ?pages,
        "Targeted OCR requested but no page boundaries available; using native text"
    );
    if failed_ocr_fallback_is_total_loss(&native_text) {
        return Err(crate::XbergError::inference(
            "ocr",
            format!(
                "Targeted OCR was required for pages {pages:?} but no page boundaries \
                                     were available, and no native text could be recovered"
            ),
        ));
    }
    routing.fallback_warnings.push(crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("ocr"),
        message: std::borrow::Cow::Owned(format!(
            "Targeted OCR was required for pages {pages:?} but no page boundaries were \
                                 available; those pages retain native text that was below the OCR-trigger \
                                 quality threshold and may be empty or incomplete."
        )),
    });
    Ok((native_text, ExtractionMethod::Native))
}

#[cfg(all(feature = "layout-detection", feature = "ocr", not(target_arch = "wasm32")))]
fn hidden_layer_probe_layout<'a>(route: &'a OcrRouteInputs<'_>) -> ocr::HiddenLayerProbeLayout<'a> {
    let images = route.layout.images.as_deref();
    let detections = route.layout.detections.as_deref();
    ocr::HiddenLayerProbeLayout {
        images: images.filter(|_| detections.is_some()),
        detections,
        pages: route.layout_pages,
    }
}

#[cfg(ocr_native)]
fn scanned_pages<'a>(route: &'a OcrRouteInputs<'_>) -> impl Iterator<Item = u32> + 'a {
    let pages = route.pdf_metadata.pdf_specific.scanned_pages.as_deref();
    pages.unwrap_or(&[]).iter().copied()
}

#[cfg(ocr_native)]
fn time_unread_pages(routing: &OcrRoutingState) -> AHashSet<u32> {
    // The unread-page diagnostic can mark the native text as recovered even though OCR never finished. ~keep
    routing
        .page_failures
        .iter()
        .filter(|failure| failure.error == ocr::TIME_LIMIT_UNREAD_PAGE_ERROR)
        .map(|failure| failure.page)
        .collect()
}

#[cfg(ocr_native)]
async fn probe_rejected_selected_layers(
    route: &mut OcrRouteInputs<'_>,
    routing: &OcrRoutingState,
    native_text: &str,
    judged: &[u32],
    selected: &[u32],
) -> Result<HiddenLayerReads> {
    let accepted = routing.results_map.as_ref();
    let unread = time_unread_pages(routing);
    let mut excluded = Vec::new();
    let mut added = Vec::new();
    for page in scanned_pages(route) {
        if !selected.contains(&page)
            || unread.contains(&page)
            || accepted.is_some_and(|pages| pages.contains_key(&page))
        {
            excluded.push(page);
        } else if route.outlined_ocr_pages.uncovered.contains(&page)
            && !judged.contains(&page)
            && !route.outlined_ocr_pages.stopped.contains(&page)
        {
            added.push(page);
        }
    }

    let limited = route
        .config
        .runtime
        .added_page_work
        .as_ref()
        .filter(|_| !added.is_empty())
        .map(|work| work.read(&added));
    let probe = probe_hidden_layers(route, native_text, judged, &excluded).await;
    let stopped = limited.map(AddedPageRead::stopped).unwrap_or_default();
    route.outlined_ocr_pages.leave_out(&stopped);
    let mut reads = probe?;
    reads.pages.retain(|page, _| !stopped.contains(page));
    Ok(reads)
}

#[cfg(ocr_native)]
async fn probe_hidden_layers(
    route: &OcrRouteInputs<'_>,
    native_text: &str,
    judged: &[u32],
    already_read: &[u32],
) -> Result<HiddenLayerReads> {
    let (content, config, boundaries) = (route.content, route.config, route.boundaries);
    let scanned: Vec<u32> = scanned_pages(route)
        .filter(|page| {
            !judged.contains(page) && !already_read.contains(page) && !route.outlined_ocr_pages.stopped.contains(page)
        })
        .collect();
    let probe = ocr::probe_incomplete_hidden_layers(
        native_text,
        boundaries.unwrap_or(&[]),
        &scanned,
        content,
        config,
        #[cfg(feature = "layout-detection")]
        hidden_layer_probe_layout(route),
    )
    .await?;
    let Some(mixed_run) = probe else {
        return Ok(HiddenLayerReads::default());
    };
    Ok(HiddenLayerReads::from_run(mixed_run).1)
}

/// What a run of the hidden-layer probe put in place of the layers it replaced, kept apart from the routing
/// state until the route decides which of those pages keep the probe's read.
#[cfg(ocr_native)]
#[derive(Default)]
struct HiddenLayerReads {
    pages: ahash::AHashMap<u32, String>,
    structured_pages: ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
    preprocessing: ahash::AHashMap<u32, crate::types::ImagePreprocessingMetadata>,
    confidence: ahash::AHashMap<u32, crate::types::page::PageOcrConfidence>,
    warnings: Vec<crate::types::ProcessingWarning>,
    page_failures: Vec<crate::types::OcrPageFailure>,
}

#[cfg(ocr_native)]
impl HiddenLayerReads {
    /// The probe's text and its reads. The structured page documents let the renderer replace the hidden
    /// layer with the same paragraphs as the page content, and let Plain write a table as rows and not as
    /// the Markdown of the transcript. ~keep
    fn from_run(run: ocr::MixedOcrRun) -> (String, Self) {
        let MixedOcrPages {
            text,
            results_map: pages,
            structured_pages,
            preprocessing_by_page: preprocessing,
            confidence_by_page: confidence,
            warnings,
            page_failures,
            ..
        } = run.pages;
        let reads = Self {
            pages,
            structured_pages,
            preprocessing,
            confidence,
            warnings,
            page_failures,
        };
        (text, reads)
    }

    /// Merges another probe's reads into this one.
    fn extend(&mut self, other: Self) {
        self.pages.extend(other.pages);
        self.structured_pages.extend(other.structured_pages);
        self.preprocessing.extend(other.preprocessing);
        self.confidence.extend(other.confidence);
        self.warnings.extend(other.warnings);
        self.page_failures.extend(other.page_failures);
    }

    /// Moves the warnings, the page failures and the per-page OCR facts of the kept pages into `routing`,
    /// and returns the kept pages' reads.
    fn adopt(self, routing: &mut OcrRoutingState) -> ahash::AHashMap<u32, String> {
        let pages = self.pages;
        let structured_pages: ahash::AHashMap<_, _> = self
            .structured_pages
            .into_iter()
            .filter(|(page, _)| pages.contains_key(page))
            .collect();
        if !structured_pages.is_empty() {
            routing
                .structured_pages
                .get_or_insert_with(Default::default)
                .extend(structured_pages);
        }
        routing.preprocessing_by_page.extend(
            self.preprocessing
                .into_iter()
                .filter(|(page, _)| pages.contains_key(page)),
        );
        routing
            .confidence_by_page
            .extend(self.confidence.into_iter().filter(|(page, _)| pages.contains_key(page)));
        routing.fallback_warnings.extend(self.warnings);
        for failure in self.page_failures {
            match routing
                .page_failures
                .iter_mut()
                .find(|known| known.page == failure.page)
            {
                Some(known) => known.recovered |= failure.recovered,
                None => routing.page_failures.push(failure),
            }
        }
        pages
    }
}

/// The pages the hidden-layer probe judged before the band rule, and the reads it put in place of their layers.
#[cfg(ocr_native)]
struct HiddenLayerJudgement {
    judged: Vec<u32>,
    reads: HiddenLayerReads,
}

/// Lets the hidden-layer probe judge the pages whose text layer paints nothing before the band rule reads
/// them. A page whose layer the probe completes or replaces leaves the margin-only list; the band rule
/// reads the others: a font the probe cannot audit, or a layer that holds words the read lacks. A long
/// hidden layer is judged only here, so the probe leaves it native when it does not replace it. A page
/// that the quality gate sends to OCR is not probed: the fallback reads it. ~keep
#[cfg(ocr_native)]
async fn judge_hidden_layers_first(
    route: &mut OcrRouteInputs<'_>,
    native_text: &str,
    decision: &ocr::OcrFallbackDecision,
) -> Result<HiddenLayerJudgement> {
    let mut judged = std::mem::take(&mut route.outlined_ocr_pages.hidden_layer);
    judged.extend(std::mem::take(&mut route.outlined_ocr_pages.long_hidden_layer));
    judged.sort_unstable();
    judged.dedup();
    judged.retain(|&page| !gate_reads_page(decision, page) && !route.outlined_ocr_pages.stopped.contains(&page));
    let added = &route.outlined_ocr_pages.uncovered;
    let added: Vec<u32> = judged.iter().copied().filter(|page| added.contains(page)).collect();
    let work = route.config.runtime.added_page_work.clone();
    let limited = work.map(|work| work.read(&added));
    let probe = ocr::probe_incomplete_hidden_layers(
        native_text,
        route.boundaries.unwrap_or(&[]),
        &judged,
        route.content,
        route.config,
        #[cfg(feature = "layout-detection")]
        hidden_layer_probe_layout(route),
    )
    .await?;
    let stopped = limited.map(AddedPageRead::stopped).unwrap_or_default();
    route.outlined_ocr_pages.leave_out(&stopped);
    judged.retain(|page| !stopped.contains(page));
    let mut reads = if let Some(run) = probe.filter(|_| !judged.is_empty()) {
        #[cfg(feature = "layout-detection")]
        let mut run = run;
        #[cfg(feature = "layout-detection")]
        if let Some(inputs) = run.layout_inputs.take() {
            route.probe_layout_inputs = Some(inputs);
        }
        HiddenLayerReads::from_run(run).1
    } else {
        HiddenLayerReads::default()
    };
    reads.pages.retain(|page, _| !stopped.contains(page));
    route
        .outlined_ocr_pages
        .margin_only
        .retain(|page| !reads.pages.contains_key(page));
    Ok(HiddenLayerJudgement { judged, reads })
}

/// Puts the probe's reads in place of their pages in the routed text. A page the route read itself keeps
/// that read with its tables, and a whole-document read holds every page. ~keep
#[cfg(ocr_native)]
fn put_hidden_layer_reads(
    boundaries: Option<&[crate::types::PageBoundary]>,
    routing: &mut OcrRoutingState,
    (text, method): (String, ExtractionMethod),
    mut reads: HiddenLayerReads,
    stopped: &[u32],
) -> (String, ExtractionMethod) {
    if method == ExtractionMethod::Ocr {
        return (text, method);
    }
    let unread = time_unread_pages(routing);
    reads
        .pages
        .retain(|page, _| !stopped.contains(page) && !unread.contains(page));
    if let Some(read) = routing.results_map.as_ref() {
        reads.pages.retain(|page, _| !read.contains_key(page));
    }
    let Some(bounds) = boundaries.filter(|_| !reads.pages.is_empty()) else {
        return (text, method);
    };
    let current = routing.results_map.as_ref().map_or_else(
        || bounds.to_vec(),
        |accepted| ocr::boundaries_after_replacements(bounds, accepted),
    );
    let pages = reads.adopt(routing);
    let text = ocr::apply_ocr_page_replacements(&text, &current, &pages);
    routing.results_map.get_or_insert_with(Default::default).extend(pages);
    (text, ExtractionMethod::Mixed)
}

#[cfg(ocr_native)]
async fn read_picture_pages(
    route: &OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    routed: (String, ExtractionMethod),
    gate: &AutoGate,
) -> Result<(String, ExtractionMethod)> {
    let (content, config, boundaries) = (route.content, route.config, route.boundaries);
    let (mut text, mut method) = routed;
    let stopped = &route.outlined_ocr_pages.stopped;
    let candidates = gate.picture_candidates.iter().copied();
    let candidates: Vec<u32> = candidates
        .filter(|page| !gate.failing_pages.contains(page) || stopped.contains(page))
        .collect();
    if method != ExtractionMethod::Ocr
        && !candidates.is_empty()
        && let Some(bounds) = boundaries
    {
        let current_bounds = routing.results_map.as_ref().map_or_else(
            || bounds.to_vec(),
            |accepted| ocr::boundaries_after_replacements(bounds, accepted),
        );
        routing.picture_pages = picture_layer::read_retained_picture_pages(
            content,
            &text,
            &current_bounds,
            &candidates,
            routing.results_map.as_ref(),
            config,
        )
        .await?;
        if !routing.picture_pages.is_empty() {
            let additions = routing
                .picture_pages
                .iter()
                .map(|(&page, read)| (page, read.transcript()))
                .collect();
            text = ocr::apply_ocr_page_replacements(&text, &current_bounds, &additions);
            routing
                .results_map
                .get_or_insert_with(Default::default)
                .extend(additions);
            if routing.picture_pages.values().any(|page| page.raster.is_some()) {
                method = ExtractionMethod::Mixed;
            }
        }
    }
    Ok((text, method))
}

#[cfg(test)]
mod outlined_pages_tests {
    use super::super::extraction::OutlinedPages;
    use super::*;

    #[cfg(all(ocr_native, async_native))]
    #[tokio::test(start_paused = true)]
    async fn a_selected_deadline_never_starts_the_rejected_layer_probe() {
        use crate::cancellation::CancellationToken;
        use crate::core::config::ExtractionRuntime;
        use std::{cell::Cell, future::poll_fn, task::Poll, time::Duration};

        let _clock = crate::core::clock::follow_timers();
        let native = "A page with native words remains available";
        let boundaries = [crate::types::PageBoundary {
            page_number: 2,
            byte_start: 0,
            byte_end: native.len(),
        }];
        let targeted_started = Cell::new(false);
        let follow_up_started = Cell::new(false);
        let route = |read: SelectedPagesRead| {
            let (routed, layer) = read.into_route(Some(native.into()));
            if layer.is_some() {
                follow_up_started.set(true);
            }
            routed
        };
        let token = CancellationToken::new();
        token.set_deadline(crate::core::clock::now() + Duration::from_millis(50));
        let config = ExtractionConfig {
            runtime: ExtractionRuntime::with_token(token.clone()),
            ..Default::default()
        };
        let mut routing = OcrRoutingState {
            results_map: Some([(1, "completed sibling".into())].into_iter().collect()),
            ..Default::default()
        };
        let pending = poll_fn(|_| {
            targeted_started.set(true);
            Poll::Pending
        });
        let run = read_within_limit(&config, &mut routing, 1, pending).await;
        assert!(targeted_started.get(), "the original read must have been polled");
        assert!(run.is_none());
        assert!(token.result_is_partial());
        assert_eq!(routing.fallback_warnings.len(), 1);
        let read = finish_selected_pages_read(&mut routing, native.into(), &boundaries, &[2], run).unwrap();
        assert_eq!(route(read), (native.to_owned(), ExtractionMethod::Native));
        assert!(!follow_up_started.get(), "the follow-up cannot use the reserved time");
        assert_eq!(routing.results_map.as_ref().unwrap()[&1], "completed sibling");

        let timeout = Err(crate::XbergError::Timeout {
            elapsed_ms: 50,
            limit_ms: 50,
        });
        let read = finish_selected_pages_read(&mut routing, native.into(), &boundaries, &[2], Some(timeout)).unwrap();
        assert_eq!(route(read), (native.to_owned(), ExtractionMethod::Native));
        assert!(
            !follow_up_started.get(),
            "a returned timeout cannot trigger the stock probe"
        );

        let ready = std::future::ready(Err(crate::XbergError::inference("ocr", "selected OCR rejected")));
        let run = read_within_limit(&ExtractionConfig::default(), &mut routing, 1, ready).await;
        let read = finish_selected_pages_read(&mut routing, native.into(), &boundaries, &[2], run).unwrap();
        assert_eq!(route(read), (native.to_owned(), ExtractionMethod::Native));
        assert!(
            follow_up_started.get(),
            "a completed rejection still permits the stock probe"
        );
    }

    #[cfg(all(ocr_native, async_native))]
    #[tokio::test]
    async fn a_stopped_hidden_scan_is_not_reprobed_beside_a_completed_scan() {
        use crate::core::config::OutputFormat;
        use crate::pdf::metadata::{PdfExtractionMetadata, PdfMetadata};
        use crate::pdf::native::added_page_work::{AddedPageWork, MAX_PAGE_WORK, testing};
        use crate::types::PageBoundary;
        use xberg_native_pdf::limits::RenderWork;

        let (pdf, layer, witness) = super::super::added_page_work_tests::hidden_scan_pair();
        let content = bytes::Bytes::from(pdf);
        let native_pages = ["A native page", layer.as_str(), layer.as_str()];
        let text = native_pages.join("\n\n");
        let mut start = 0;
        let boundaries: Vec<_> = native_pages
            .iter()
            .enumerate()
            .map(|(index, page)| {
                let end = start + page.len();
                let boundary = PageBoundary {
                    page_number: index as u32 + 1,
                    byte_start: start,
                    byte_end: end,
                };
                start = end + 2;
                boundary
            })
            .collect();
        let metadata = PdfExtractionMetadata {
            title: None,
            subject: None,
            authors: None,
            keywords: None,
            created_at: None,
            modified_at: None,
            created_by: None,
            pdf_specific: PdfMetadata {
                page_count: Some(3),
                scanned_pages: Some(vec![2, 3]),
                ..Default::default()
            },
            page_structure: None,
        };

        for format in [OutputFormat::Plain, OutputFormat::Markdown] {
            testing::limit_next(MAX_PAGE_WORK, MAX_PAGE_WORK);
            let work = AddedPageWork::of_document();
            work.open(3);
            assert!(work.check(1, || true));
            assert!(work.check(2, || true));
            let reading = work.read(&[3]);
            assert_eq!(work.start_batch(&[2]), [2]);
            work.spend(2, MAX_PAGE_WORK);
            work.settle_batch(&[2]);
            let stopped = reading.stopped();
            assert_eq!(stopped, [3]);

            let mut outlined = OutlinedPages {
                uncovered: vec![2],
                ..Default::default()
            };
            outlined.leave_out(&stopped);
            let mut config = ExtractionConfig {
                output_format: format,
                use_cache: false,
                ..Default::default()
            };
            config.runtime.added_page_work = Some(std::sync::Arc::clone(&work));
            #[cfg(feature = "layout-detection")]
            let (mut images, mut detections, mut acceleration, mut rendered_pages) = (None, None, None, Vec::new());
            #[cfg(all(
                feature = "layout-detection",
                any(feature = "formula-recognition", feature = "liter-llm")
            ))]
            let mut native_only = None;
            let mut route = OcrRouteInputs {
                content: &content,
                config: &config,
                path: None,
                layout_pages: None,
                pdf_metadata: &metadata,
                tables: &[],
                boundaries: Some(&boundaries),
                page_contents: None,
                has_pre_rendered_doc: false,
                outlined_ocr_pages: &mut outlined,
                #[cfg(feature = "layout-detection")]
                layout: super::super::native_routing::MarkdownLayoutInputs {
                    images: &mut images,
                    detections: &mut detections,
                    acceleration_override: &mut acceleration,
                    rendered_pages: &mut rendered_pages,
                    degraded_pages: &[],
                    #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
                    native_only: &mut native_only,
                },
                #[cfg(feature = "layout-detection")]
                probe_layout_inputs: None,
            };
            let unguarded = ocr::probe_incomplete_hidden_layers(
                &text,
                &boundaries,
                &[2, 3],
                &content,
                &config,
                #[cfg(feature = "layout-detection")]
                hidden_layer_probe_layout(&route),
            )
            .await
            .expect("stock probe succeeds")
            .expect("both scans have eligible hidden text layers");
            assert!(
                unguarded
                    .pages
                    .results_map
                    .get(&3)
                    .is_some_and(|read| read.contains(witness)),
                "the raw stock probe must accept the stopped page when given both pages"
            );

            let mut partial_routing = OcrRoutingState::default();
            let partial_run = ocr::MixedOcrRun {
                pages: MixedOcrPages {
                    text: text.replacen(native_pages[0], "completed OCR sibling", 1),
                    results_map: [(1, "completed OCR sibling".into())].into_iter().collect(),
                    structured_pages: Default::default(),
                    llm_usage: Vec::new(),
                    page_rasters: None,
                    formulas: Vec::new(),
                    preprocessing_by_page: Default::default(),
                    confidence_by_page: Default::default(),
                    warnings: Vec::new(),
                    page_failures: vec![crate::types::OcrPageFailure {
                        page: 2,
                        error: ocr::TIME_LIMIT_UNREAD_PAGE_ERROR.into(),
                        recovered: true,
                    }],
                },
                #[cfg(feature = "formula-recognition")]
                formula_layout_inputs: None,
                #[cfg(feature = "layout-detection")]
                layout_inputs: None,
            };
            let (partial, layer_for_probe) = finish_selected_pages_read(
                &mut partial_routing,
                text.clone(),
                &boundaries,
                &[1, 2],
                Some(Ok(partial_run)),
            )
            .unwrap()
            .into_route(Some(text.clone()));
            assert_eq!(partial.1, ExtractionMethod::Mixed);
            let mut partial_reads = probe_rejected_selected_layers(
                &mut route,
                &partial_routing,
                &layer_for_probe.expect("the page-level receipt decides which reads can run"),
                &[],
                &[1, 2],
            )
            .await
            .unwrap();
            assert!(
                !partial_reads.pages.contains_key(&2),
                "a time-unread page must not enter the terminal stock probe"
            );
            partial_reads.pages.insert(2, "stale hidden read".into());
            let (partial, _) = put_hidden_layer_reads(
                route.boundaries,
                &mut partial_routing,
                partial,
                partial_reads,
                &route.outlined_ocr_pages.stopped,
            );
            assert!(partial.starts_with("completed OCR sibling"));
            assert!(partial.ends_with(&format!("{layer}\n\n{layer}")));
            assert_eq!(partial_routing.results_map.as_ref().unwrap().len(), 1);
            let [failure] = partial_routing.page_failures.as_slice() else {
                panic!("the deadline must leave exactly one page diagnostic");
            };
            assert_eq!(failure.page, 2);
            assert_eq!(failure.error, ocr::TIME_LIMIT_UNREAD_PAGE_ERROR);
            assert!(failure.recovered, "the unread page kept its native text");

            let mut routing = OcrRoutingState::default();
            let routed = selected_pages_failed(
                &mut routing,
                text.clone(),
                &boundaries,
                &[2],
                crate::XbergError::inference("ocr", "selected scan read failed"),
            )
            .unwrap();
            assert_eq!(routed.1, ExtractionMethod::Native);
            let recorded = work.events().len();
            let mut reads = probe_rejected_selected_layers(&mut route, &routing, &text, &[], &[2, 3])
                .await
                .unwrap();
            assert!(
                reads.pages.get(&2).is_some_and(|read| read.contains(witness)),
                "the completed sibling must have an accepted stock hidden-layer read"
            );
            assert!(
                !reads.pages.contains_key(&3),
                "a stopped page must have no later accepted stock hidden-layer read"
            );
            assert!(
                work.events()[recorded..]
                    .iter()
                    .any(|event| matches!(event, testing::Event::Render(1, units) if *units > 0)),
                "the eligible uncovered sibling must charge its terminal stock render to the work budget"
            );
            reads.pages.insert(3, "stale hidden read".into());
            for (page, label, dpi, words) in [(2, "completed scan", 300, 30), (3, "stopped scan", 200, 20)] {
                let mut document = crate::types::internal::InternalDocument::new("pdf");
                document.metadata.title = Some(label.into());
                reads.structured_pages.insert(page, document);
                reads.preprocessing.insert(
                    page,
                    crate::types::ImagePreprocessingMetadata {
                        original_dimensions: (100, 200).into(),
                        original_dpi: (f64::from(dpi), f64::from(dpi)).into(),
                        target_dpi: dpi,
                        scale_factor: 1.0,
                        auto_adjusted: false,
                        final_dpi: dpi,
                        new_dimensions: None,
                        resample_method: "LANCZOS3".into(),
                        dimension_clamped: false,
                        calculated_dpi: None,
                        skipped_resize: true,
                        resize_error: None,
                    },
                );
                reads.confidence.insert(
                    page,
                    crate::types::page::PageOcrConfidence {
                        score: Some(0.9),
                        word_count: words,
                        backend: "tesseract".into(),
                    },
                );
            }
            let (text, method) = put_hidden_layer_reads(
                route.boundaries,
                &mut routing,
                routed,
                reads,
                &route.outlined_ocr_pages.stopped,
            );
            assert_eq!(method, ExtractionMethod::Mixed);
            assert_eq!(text.matches(witness).count(), 1);
            assert!(text.ends_with(&layer));
            assert!(
                routing
                    .results_map
                    .as_ref()
                    .is_some_and(|pages| pages.len() == 1 && pages.contains_key(&2))
            );
            let structured = routing.structured_pages.expect("completed structured read");
            assert_eq!(structured.len(), 1);
            assert_eq!(structured[&2].metadata.title.as_deref(), Some("completed scan"));
            assert_eq!(routing.preprocessing_by_page.len(), 1);
            assert_eq!(routing.preprocessing_by_page[&2].final_dpi, 300);
            assert_eq!(routing.confidence_by_page.len(), 1);
            assert_eq!(routing.confidence_by_page[&2].word_count, 30);
        }
    }

    fn decision(failing_pages: Vec<u32>, whole_doc_failure: bool) -> ocr::OcrFallbackDecision {
        ocr::OcrFallbackDecision {
            stats: Default::default(),
            avg_non_whitespace: 0.0,
            avg_alnum: 0.0,
            fallback: !failing_pages.is_empty(),
            failing_pages,
            whole_doc_failure,
        }
    }

    fn pages(sparse_body: &[u32], margin_only: &[u32]) -> OutlinedPages {
        OutlinedPages {
            sparse_body: sparse_body.to_vec(),
            margin_only: margin_only.to_vec(),
            ..Default::default()
        }
    }

    #[cfg(ocr_native)]
    #[test]
    fn the_fallback_reads_the_failing_pages_or_every_page_and_never_an_accepted_document() {
        assert!(gate_reads_page(&decision(vec![2], false), 2), "a selected page");
        assert!(
            !gate_reads_page(&decision(vec![2], false), 1),
            "an accepted page beside it"
        );
        assert!(
            gate_reads_page(&decision(vec![2], true), 1),
            "a whole-document fallback reads every page"
        );
        assert!(!gate_reads_page(&decision(vec![], false), 1), "an accepted document");
    }

    #[test]
    fn a_margin_only_page_becomes_a_failing_page_and_leaves_the_list() {
        let (mut outlined, mut decision) = (pages(&[], &[2]), decision(vec![], false));
        apply_outlined_pages(&mut outlined, &mut decision, &mut Vec::new(), &[], true);
        assert_eq!(decision.failing_pages, vec![2]);
        assert!(outlined.margin_only.is_empty());
        assert_eq!(outlined.band_kept, vec![2]);
        assert!(outlined.sparse_body.is_empty());
    }

    #[test]
    fn a_sparse_body_page_keeps_its_native_lines_and_is_not_a_failing_page_twice() {
        let (mut outlined, mut decision) = (pages(&[2, 3], &[]), decision(vec![3], false));
        apply_outlined_pages(&mut outlined, &mut decision, &mut Vec::new(), &[], true);
        assert_eq!(
            outlined.sparse_body,
            vec![2],
            "page 3 already fails and loses the native-lines check"
        );
    }

    #[test]
    fn a_margin_only_page_that_already_fails_takes_no_band_rule() {
        let (mut outlined, mut decision) = (pages(&[], &[2, 3]), decision(vec![3], false));
        apply_outlined_pages(&mut outlined, &mut decision, &mut Vec::new(), &[], true);
        assert_eq!(outlined.band_kept, vec![2], "page 3 already fails and keeps its checks");
        let mut failing = decision.failing_pages.clone();
        failing.sort_unstable();
        assert_eq!(failing, vec![2, 3]);
    }

    #[test]
    fn a_margin_only_page_in_a_native_script_takes_the_band_rule_and_leaves_the_script_list() {
        for whole_doc_failure in [false, true] {
            let (mut outlined, mut decision) = (pages(&[], &[2]), decision(vec![2, 4], whole_doc_failure));
            let mut native_script = vec![2, 4];
            apply_outlined_pages(&mut outlined, &mut decision, &mut native_script, &[], true);
            assert_eq!(outlined.band_kept, vec![2], "whole document {whole_doc_failure}");
            assert_eq!(native_script, vec![4], "page 4 has body text and keeps the script rule");
        }
    }

    #[test]
    fn a_covered_native_layer_page_becomes_failing_and_keeps_no_native_lines() {
        let mut outlined = OutlinedPages {
            covered_layer: vec![2],
            sparse_body: vec![2],
            margin_only: vec![2],
            ..Default::default()
        };
        let mut decision = decision(vec![], false);
        let mut native_script = vec![2];
        apply_outlined_pages(&mut outlined, &mut decision, &mut native_script, &[], true);
        assert_eq!(decision.failing_pages, vec![2]);
        assert!(decision.fallback);
        assert!(outlined.band_kept.is_empty());
        assert!(outlined.sparse_body.is_empty());
        assert!(native_script.is_empty());
    }

    #[test]
    fn a_misread_margin_only_page_in_a_native_script_keeps_the_script_rule() {
        let (mut outlined, mut decision) = (pages(&[], &[2]), decision(vec![2], false));
        let mut native_script = vec![2];
        apply_outlined_pages(&mut outlined, &mut decision, &mut native_script, &[2], true);
        assert!(outlined.band_kept.is_empty());
        assert_eq!(native_script, vec![2]);
    }

    #[test]
    fn a_whole_document_failure_takes_no_page_list_from_the_symbol_layers() {
        let mut whole = decision(Vec::new(), true);
        flag_no_text_pages(&mut whole, &[2], Some(4));
        assert!(whole.failing_pages.is_empty(), "{:?}", whole.failing_pages);

        let mut pages = decision(vec![1], false);
        flag_no_text_pages(&mut pages, &[2], Some(4));
        assert_eq!(pages.failing_pages, vec![1, 2]);
    }

    #[test]
    fn a_page_that_already_fails_leaves_the_lists_of_uncovered_marks() {
        // Pages 2 and 4 already fail, or the whole document does. Pages 4 and 5 hold only margin text. ~keep
        for (failing, whole_doc_failure, added, sparse_body, band_kept) in [
            (vec![], true, vec![], vec![], vec![]),
            (vec![2, 4], false, vec![3, 5], vec![3], vec![5]),
        ] {
            let mut outlined = OutlinedPages {
                uncovered: vec![2, 3, 4, 5],
                textless: vec![2, 3, 4, 5],
                ..pages(&[2, 3], &[4, 5])
            };
            let mut decision = decision(failing, whole_doc_failure);
            let mut native_script = vec![4];
            apply_outlined_pages(&mut outlined, &mut decision, &mut native_script, &[], true);
            let case = format!("whole document {whole_doc_failure}");
            assert_eq!(outlined.uncovered, added, "{case}");
            assert_eq!(outlined.textless, added, "{case}");
            assert_eq!(outlined.sparse_body, sparse_body, "{case}");
            assert_eq!(outlined.band_kept, band_kept, "{case}");
            assert_eq!(native_script, vec![4], "{case}: page 4 keeps the script rule");
        }
    }

    #[test]
    fn a_whole_document_failure_clears_the_sparse_body_pages() {
        let (mut outlined, mut decision) = (pages(&[2], &[3]), decision(vec![], true));
        apply_outlined_pages(&mut outlined, &mut decision, &mut Vec::new(), &[], true);
        assert_eq!(outlined.band_kept, vec![3]);
        assert!(outlined.sparse_body.is_empty());
        assert!(decision.failing_pages.is_empty());
    }
}

#[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[path = "native_auto_route/band_route_tests.rs"]
mod band_route_tests;

/// The automatic route holds a copy of the Markdown layout inputs while it decides the retry of the pages
/// that keep their native text. The copy keeps the provider the layout run ended on, so those pages read
/// their formulas where the layout stage ended, as the route does when it holds nothing. ~keep
#[cfg(all(
    test,
    feature = "layout-detection",
    feature = "formula-recognition",
    feature = "ocr-pipeline"
))]
mod held_inputs_tests {
    use super::super::extraction::OutlinedPages;
    use super::super::native_routing::MarkdownLayoutInputs;
    use super::*;
    use crate::core::config::ExtractionConfig;
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};
    use crate::core::config::layout::{FormulaModel, LayoutDetectionConfig};
    use crate::pdf::metadata::{PdfExtractionMetadata, PdfMetadata};

    fn held_provider(native_script_pages: Vec<u32>) -> Option<Option<ExecutionProviderType>> {
        let config = ExtractionConfig {
            layout: Some(LayoutDetectionConfig {
                formula_model: Some(FormulaModel::LatexOcr),
                ..Default::default()
            }),
            ..Default::default()
        };
        let content = bytes::Bytes::new();
        let metadata = PdfExtractionMetadata {
            title: None,
            subject: None,
            authors: None,
            keywords: None,
            created_at: None,
            modified_at: None,
            created_by: None,
            pdf_specific: PdfMetadata::default(),
            page_structure: None,
        };
        let mut outlined = OutlinedPages::default();
        let mut images = Some(vec![std::sync::Arc::new(image::RgbImage::new(20, 30))]);
        let mut detections = Some(vec![crate::layout::DetectionResult::new(20, 30, Vec::new())]);
        // The provider the Markdown layout run ended on after its CPU retry.
        let mut acceleration = Some(AccelerationConfig {
            provider: ExecutionProviderType::Cpu,
            ..Default::default()
        });
        let mut rendered_pages = vec![true];
        let mut native_only = None;
        let mut route = OcrRouteInputs {
            content: &content,
            config: &config,
            path: None,
            layout_pages: None,
            pdf_metadata: &metadata,
            tables: &[],
            boundaries: None,
            page_contents: None,
            has_pre_rendered_doc: false,
            outlined_ocr_pages: &mut outlined,
            layout: MarkdownLayoutInputs {
                images: &mut images,
                detections: &mut detections,
                acceleration_override: &mut acceleration,
                rendered_pages: &mut rendered_pages,
                degraded_pages: &[],
                native_only: &mut native_only,
            },
            #[cfg(all(feature = "layout-detection", feature = "ocr", not(target_arch = "wasm32")))]
            probe_layout_inputs: None,
        };
        let gate = AutoGate {
            failing_pages: Vec::new(),
            fallback: false,
            native_script_pages,
            refused_layer_pages: Vec::new(),
            total_chars: 0,
            alnum_ws_chars: 0,
            alnum_ws_ratio: 0.0,
            #[cfg(ocr_native)]
            probe_reads: None,
            #[cfg(ocr_native)]
            picture_candidates: Vec::new(),
        };
        hold_markdown_inputs(&mut route, &gate).map(|(_, _, held)| held.map(|held| held.provider))
    }

    #[test]
    fn the_automatic_route_holds_the_provider_of_its_layout_run_for_the_pages_that_keep_native_text() {
        assert_eq!(held_provider(vec![2]), Some(Some(ExecutionProviderType::Cpu)));
    }

    #[test]
    fn the_automatic_route_holds_nothing_when_no_page_keeps_native_text() {
        assert_eq!(held_provider(Vec::new()), None);
    }
}

#[cfg(all(test, feature = "ocr-pipeline"))]
#[path = "native_auto_route/usage_tests.rs"]
mod usage_tests;

#[cfg(test)]
mod no_text_pages_tests {
    use super::*;

    const SYMBOLS: &str = "? ?? ??? ???? ????? ?????? ??????? ???????? ????????? ??????????";

    fn pages_of(layers: &[&str]) -> (String, Vec<crate::types::PageBoundary>) {
        let mut text = String::new();
        let boundaries = (1..)
            .zip(layers)
            .map(|(page_number, layer)| {
                let byte_start = text.len();
                text.push_str(layer);
                crate::types::PageBoundary {
                    byte_start,
                    byte_end: text.len(),
                    page_number,
                }
            })
            .collect();
        (text, boundaries)
    }

    /// Words of the given lengths, every letter turned into `glyph`.
    fn words_of(glyph: char, lengths: impl IntoIterator<Item = usize>) -> String {
        let words: Vec<String> = lengths
            .into_iter()
            .map(|length| String::from(glyph).repeat(length))
            .collect();
        words.join(" ")
    }

    #[test]
    fn a_layer_of_one_symbol_in_words_holds_no_text() {
        assert!(layer_holds_no_text(SYMBOLS));
        assert!(layer_holds_no_text(&format!("A {SYMBOLS}")), "one stray letter");
        assert!(
            !layer_holds_no_text(&format!("Page 12 and 345678 {SYMBOLS}")),
            "a label among symbols"
        );
        assert!(!layer_holds_no_text(""), "an empty layer");
        assert!(!layer_holds_no_text(" \n\t "), "a blank layer");
        assert!(!layer_holds_no_text("abcdefghi#"), "ordinary text");
    }

    #[test]
    fn one_symbol_must_be_nine_tenths_of_the_symbols() {
        let words = words_of('?', 1..=12);
        assert!(layer_holds_no_text(&format!("{words} !@%^&*")), "78 of 84");
        assert!(!layer_holds_no_text(&format!("{words} !@%^&*+~#")), "78 of 87");
    }

    #[test]
    fn the_symbol_tokens_must_have_eight_lengths() {
        let seven = words_of('?', 1..=7);
        assert!(!layer_holds_no_text(&format!("{seven} {seven} {seven}")));
        assert!(layer_holds_no_text(&format!("{seven} ????????")));
    }

    #[test]
    fn marks_that_are_not_words_hold_text() {
        for (name, rows) in [
            ("tally marks", "| || ||| |||| ||||| |||| |||\n"),
            ("arrows", "→ → ← ↑ ↓ →→ ← → ↑\n"),
            ("operators", "+ - = / < > += -= <= >= <>\n"),
            (
                "rows of number signs with a word",
                "################ total ################\n",
            ),
            ("zero amounts", "$ -    $ -    ( $ - )    % -    ** $ -\n"),
            ("number sign and colon", "# : # : # :\n"),
            ("ditto marks and bullets", "\" \" \" • • • □ □ □ ? ?\n"),
        ] {
            assert!(!layer_holds_no_text(&rows.repeat(12)), "{name}");
        }
    }

    #[test]
    fn a_ruled_line_does_not_count() {
        for leader in "._-·…–—=".chars() {
            assert!(
                !layer_holds_no_text(&words_of(leader, 4..=20)),
                "rules of {leader:?} in many lengths"
            );
            assert!(
                layer_holds_no_text(&format!(
                    "{} {}",
                    words_of('?', 1..=8),
                    String::from(leader).repeat(200)
                )),
                "a rule of {leader:?} under words"
            );
        }
        assert!(!layer_holds_no_text("S u r n a m e"), "letter-spaced text");
        let labelled: Vec<String> = (4..=15).map(|width| format!("{}:", "_".repeat(width))).collect();
        assert!(
            !layer_holds_no_text(&labelled.join("\n")),
            "rules of many widths that end in a colon have one length without the rule"
        );
    }

    /// The stated limit of the rule: a document that draws words or bars of many widths from one symbol is
    /// read by OCR although its layer is correct.
    #[test]
    fn a_bar_chart_of_one_symbol_counts_as_a_layer_without_text() {
        let chart: Vec<String> = [12, 25, 18, 31, 22, 40, 15, 28]
            .iter()
            .enumerate()
            .map(|(row, &width)| format!("Q{row} {}", "*".repeat(width)))
            .collect();
        assert!(layer_holds_no_text(&chart.join("\n")));
    }

    #[test]
    fn a_masked_document_counts_as_a_layer_without_text() {
        assert!(layer_holds_no_text(&words_of('#', [4, 2, 7, 3, 9, 5, 1, 11, 6, 8])));
    }

    #[test]
    fn a_symbol_page_the_scan_detector_does_not_list_is_not_selected() {
        let (text, boundaries) = pages_of(&[SYMBOLS, SYMBOLS, "A page of ordinary words."]);
        let config = ExtractionConfig::default();
        assert_eq!(no_text_pages(&config, &[2, 3], Some(&boundaries), &text), vec![2]);
        assert!(no_text_pages(&config, &[], Some(&boundaries), &text).is_empty());
        assert!(no_text_pages(&config, &[1, 2], None, &text).is_empty());
    }

    #[test]
    fn near_empty_fallback_false_selects_no_symbol_page() {
        let (text, boundaries) = pages_of(&[SYMBOLS]);
        let selected = |ocr_near_empty_fallback| {
            let config = ExtractionConfig {
                ocr_near_empty_fallback,
                ..Default::default()
            };
            no_text_pages(&config, &[1], Some(&boundaries), &text)
        };
        assert_eq!(selected(None), vec![1]);
        assert_eq!(selected(Some(true)), vec![1]);
        assert!(selected(Some(false)).is_empty());
    }
}

#[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
mod hidden_layer_reads_tests {
    use super::*;

    const NATIVE: &str = "aaa\n\nbbb";

    fn bounds() -> Vec<crate::types::PageBoundary> {
        [(0, 3, 1), (5, 8, 2)]
            .map(|(byte_start, byte_end, page_number)| crate::types::PageBoundary {
                byte_start,
                byte_end,
                page_number,
            })
            .to_vec()
    }

    fn reads(pages: &[(u32, &str)]) -> HiddenLayerReads {
        HiddenLayerReads {
            pages: pages.iter().map(|&(page, text)| (page, text.to_owned())).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_probe_read_takes_the_place_of_its_page_in_native_text() {
        let mut routing = OcrRoutingState::default();
        let routed = (NATIVE.to_owned(), ExtractionMethod::Native);
        let put = put_hidden_layer_reads(Some(&bounds()), &mut routing, routed, reads(&[(2, "XYZW")]), &[]);
        assert_eq!(put, ("aaa\n\nXYZW".to_owned(), ExtractionMethod::Mixed));
        assert_eq!(routing.results_map.unwrap().get(&2).map(String::as_str), Some("XYZW"));
    }

    #[test]
    fn a_page_the_route_read_keeps_that_read_and_shifts_the_next_page() {
        let mut routing = OcrRoutingState {
            results_map: Some([(1, "AAAAA".to_owned())].into_iter().collect()),
            ..Default::default()
        };
        let routed = ("AAAAA\n\nbbb".to_owned(), ExtractionMethod::Mixed);
        let put = put_hidden_layer_reads(
            Some(&bounds()),
            &mut routing,
            routed,
            reads(&[(1, "q"), (2, "XYZW")]),
            &[],
        );
        assert_eq!(put, ("AAAAA\n\nXYZW".to_owned(), ExtractionMethod::Mixed));
        let map = routing.results_map.unwrap();
        assert_eq!((map[&1].as_str(), map[&2].as_str()), ("AAAAA", "XYZW"));
    }

    #[test]
    fn a_page_the_probe_and_the_route_both_failed_keeps_one_failure_record() {
        let failure = |error: &str, recovered| crate::types::OcrPageFailure {
            page: 2,
            error: error.to_owned(),
            recovered,
        };
        let mut routing = OcrRoutingState {
            page_failures: vec![failure("route", false)],
            ..Default::default()
        };
        let routed = (NATIVE.to_owned(), ExtractionMethod::Native);
        let probe = HiddenLayerReads {
            pages: [(1, "XYZ".to_owned())].into_iter().collect(),
            page_failures: vec![failure("probe", true), failure("probe", true)],
            ..Default::default()
        };
        put_hidden_layer_reads(Some(&bounds()), &mut routing, routed, probe, &[]);
        assert_eq!(routing.page_failures, vec![failure("route", true)]);
    }

    #[test]
    fn a_whole_document_read_takes_no_probe_read() {
        let mut routing = OcrRoutingState::default();
        let routed = ("whole read".to_owned(), ExtractionMethod::Ocr);
        let put = put_hidden_layer_reads(Some(&bounds()), &mut routing, routed, reads(&[(2, "XYZW")]), &[]);
        assert_eq!(put, ("whole read".to_owned(), ExtractionMethod::Ocr));
        assert!(routing.results_map.is_none());
    }
}
