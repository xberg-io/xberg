use super::*;
use crate::structure::spatial_table_detector::{
    DEFAULT_MAX_TABLE_COLUMNS, MAX_SOURCE_SPANNED_COLUMNS, PaintedCellOwnership, SharedLineGeometry,
    TableDetectionConfig, TableStrategy, certify_source_spanned_wide_table, detect_tables_with_line_ownership,
    detect_tables_without_painted_recovery, every_cell_closed, source_spanned_rules_present, source_spanned_work_fits,
};
use crate::structure::table_extractor::Table;

mod tagged_decimal_roles;
mod visible_paint;

type TablePaths = Vec<crate::elements::PathContent>;
type RuledSourceTables = (Vec<Table>, Option<PaintedCellOwnership>);
/// One page's table words and ruling paths with the detector geometry derived from them.
type PageSources<'a> = (
    &'a [crate::layout::TextSpan],
    &'a [crate::elements::PathContent],
    &'a SharedLineGeometry,
);

impl PdfDocument {
    /// Extract tables with independent configurations using one page's words and ruling paths.
    /// Results follow the order of the supplied configurations.
    pub fn extract_tables_with_configs<const N: usize>(
        &self,
        page_index: usize,
        configs: [&crate::structure::spatial_table_detector::TableDetectionConfig; N],
    ) -> Result<[Vec<crate::structure::table_extractor::Table>; N]> {
        self.extract_tables_with_source_ownership(page_index, configs)
            .map(|tables| tables.map(|(tables, _)| tables))
    }

    /// Extract Native tables and retain certificates from accepted painted tilings.
    #[doc(hidden)]
    pub fn extract_tables_with_source_ownership<const N: usize>(
        &self,
        page_index: usize,
        configs: [&crate::structure::spatial_table_detector::TableDetectionConfig; N],
    ) -> Result<[RuledSourceTables; N]> {
        self.extract_ruled_source_tables(page_index, configs, false)
    }

    /// Retry an empty default ruled route for a fully source-spanned wide table.
    #[doc(hidden)]
    pub fn extract_tables_with_wide_source_recovery(
        &self,
        page_index: usize,
        configs: [&TableDetectionConfig; 2],
    ) -> Result<[RuledSourceTables; 2]> {
        self.extract_ruled_source_tables(page_index, configs, true)
    }

    fn extract_ruled_source_tables<const N: usize>(
        &self,
        page_index: usize,
        configs: [&TableDetectionConfig; N],
        recover_wide: bool,
    ) -> Result<[RuledSourceTables; N]> {
        self.extract_ruled_source_tables_and_paths(page_index, configs, recover_wide)
            .map(|(_, tables)| tables)
    }

    /// Run native table detection and return the original paths for later passes.
    #[doc(hidden)]
    pub fn extract_tables_with_wide_source_recovery_and_paths(
        &self,
        page_index: usize,
        configs: [&TableDetectionConfig; 2],
    ) -> Result<(TablePaths, [RuledSourceTables; 2])> {
        self.extract_ruled_source_tables_and_paths(page_index, configs, true)
    }

    fn extract_ruled_source_tables_and_paths<const N: usize>(
        &self,
        page_index: usize,
        configs: [&TableDetectionConfig; N],
        recover_wide: bool,
    ) -> Result<(TablePaths, [RuledSourceTables; N])> {
        let paths = match self.extract_paths(page_index) {
            Ok(paths) => paths,
            Err(error) => {
                // Words were read first before the ruling gate existed; keep their error. ~keep
                self.extract_table_word_spans(page_index)?;
                return Err(error);
            }
        };
        let lines = self.table_ruling_paths(page_index, &paths);
        if recover_wide && rulings_cannot_bound_a_cell(configs, &lines) {
            return Ok((paths, std::array::from_fn(|_| (Vec::new(), None))));
        }
        let spans = self.extract_table_word_spans(page_index)?;
        #[cfg(test)]
        record_table_word_spans(&spans);
        let tables = self.detect_ruled_source_tables(page_index, configs, recover_wide, &spans, &lines);
        Ok((paths, tables))
    }

    /// Run native table detection with paths already extracted from this page.
    #[doc(hidden)]
    pub fn extract_tables_with_wide_source_recovery_from_paths(
        &self,
        page_index: usize,
        configs: [&TableDetectionConfig; 2],
        paths: &[crate::elements::PathContent],
    ) -> Result<[RuledSourceTables; 2]> {
        let spans = self.extract_table_word_spans(page_index)?;
        #[cfg(test)]
        record_table_word_spans(&spans);
        let lines = self.table_ruling_paths(page_index, paths);
        Ok(self.detect_ruled_source_tables(page_index, configs, true, &spans, &lines))
    }

    fn table_ruling_paths(
        &self,
        page_index: usize,
        paths: &[crate::elements::PathContent],
    ) -> Vec<crate::elements::PathContent> {
        // GH#1656: a page-sized background rectangle passes is_table_primitive
        // (its <1000pt bound doesn't exclude A4/Letter) and then unions every
        // other primitive on the page into one cluster. Drop it here, where the
        // real MediaBox is available; a failed MediaBox lookup leaves every
        // primitive alone rather than filtering on garbage. ~keep
        let media_box = self.get_page_media_box(page_index).ok();
        paths
            .iter()
            .filter(|p| {
                #[cfg(test)]
                crate::structure::spatial_table_detector::header_source_diagnostic::event("raw_path", || {
                    serde_json::json!(p)
                });
                p.is_table_primitive()
            })
            .filter(|p| match media_box {
                Some(mb) => !p.is_page_frame_rectangle(mb),
                None => true,
            })
            .cloned()
            .collect()
    }

    #[tracing::instrument(
        name = "xberg_native_pdf::detect_ruled_tables",
        level = "debug",
        skip_all,
        fields(page_index = page_index)
    )]
    fn detect_ruled_source_tables<const N: usize>(
        &self,
        page_index: usize,
        configs: [&TableDetectionConfig; N],
        recover_wide: bool,
        spans: &[crate::layout::TextSpan],
        lines: &[crate::elements::PathContent],
    ) -> [RuledSourceTables; N] {
        #[cfg(test)]
        crate::structure::spatial_table_detector::header_source_diagnostic::event("filtered_paths", || {
            serde_json::json!(lines)
        });

        // Lines/Lines routes, including wide recovery, require ruling paths. ~keep
        if recover_wide && lines.is_empty() && configs.iter().all(|config| is_line_only(config)) {
            return std::array::from_fn(|_| (Vec::new(), None));
        }

        // Same prose-rejection filter `extract_page_tables` applies to the
        // extract_text/to_markdown/to_html path — this public API called
        // `detect_tables_with_lines` directly with no post-filter at all, so
        // it was already able to fabricate/garble tables on any prose-shaped
        // spatial candidate, independent of anything else in this function. ~keep
        let visible_bounds = std::cell::OnceCell::new();
        let page_bounds = || *visible_bounds.get_or_init(|| visible_paint::plain_page_bounds(self, page_index));
        let shared = SharedLineGeometry::default();
        let mut results = configs.map(|config| {
            let _config_span = tracing::debug_span!(
                "xberg_native_pdf::detect_ruled_tables_config",
                min_cols = config.min_table_columns,
                max_cols = config.max_table_columns
            )
            .entered();
            let (mut tables, ownership) = detect_tables_with_line_ownership(spans, lines, config, &shared);
            let mut wide_ownership = None;
            tables.retain(|table| {
                is_public_ruled_table(table, lines) || {
                    let certified = wide_ruled_ownership(table, config, spans, lines, page_bounds);
                    let admitted = certified.is_some();
                    wide_ownership = certified.or(wide_ownership.take());
                    admitted
                }
            });
            let ownership = wide_ownership.or(ownership).filter(|_| tables.len() == 1);
            (tables, ownership)
        });
        certify_empty_legacy_routes(&mut results, configs, (spans, lines, &shared));
        if recover_wide {
            recover_empty_ruled_routes(
                self,
                page_index,
                configs,
                &mut results,
                (spans, lines, &shared),
                page_bounds,
            );
        }
        if spans.iter().any(|span| span.mcid.is_some()) {
            self.retain_tagged_decimal_roles(page_index, &mut results);
        }
        results
    }
}

#[cfg(test)]
fn record_table_word_spans(spans: &[crate::layout::TextSpan]) {
    crate::structure::spatial_table_detector::header_source_diagnostic::event("table_word_spans", || {
        serde_json::json!(
            spans
                .iter()
                .enumerate()
                .map(|(id, span)| serde_json::json!({"id": id, "span": span}))
                .collect::<Vec<_>>()
        )
    });
}

fn replace_collapsed_grids<const N: usize>(
    document: &PdfDocument,
    page: usize,
    configs: [&TableDetectionConfig; N],
    results: &mut [RuledSourceTables; N],
    lines: &[crate::elements::PathContent],
) {
    for (config, (tables, ownership)) in configs.into_iter().zip(results) {
        if is_line_only(config)
            && ownership.is_none()
            && let [ordinary] = tables.as_mut_slice()
            && let Some(recovered) = super::body_paint::replace_collapsed(document, page, config, ordinary)
            && is_public_ruled_table(&recovered, lines)
        {
            *ordinary = recovered;
        }
    }
}

fn recover_empty_ruled_routes<const N: usize>(
    document: &PdfDocument,
    page: usize,
    configs: [&TableDetectionConfig; N],
    results: &mut [RuledSourceTables; N],
    sources: PageSources<'_>,
    page_bounds: impl FnOnce() -> Option<crate::geometry::Rect>,
) {
    if results.iter().any(|(tables, _)| !tables.is_empty()) {
        replace_collapsed_grids(document, page, configs, results, sources.1);
        return;
    }
    let (Some(config), Some(last)) = (configs.last().copied(), results.last_mut()) else {
        return;
    };
    if let Some(recovered) = recover_wide_source_table(config, sources, page_bounds) {
        *last = recovered;
    }
}

fn is_line_only(config: &TableDetectionConfig) -> bool {
    config.horizontal_strategy == TableStrategy::Lines && config.vertical_strategy == TableStrategy::Lines
}

/// Axis tolerance the Lines/Lines detector classifies rules with.
const RULE_AXIS_TOLERANCE: f32 = 2.0;

/// Whether the Lines/Lines routes, wide recovery included, must come back empty
/// whatever the page's words are, so building those words can be skipped.
///
/// With no rule that reads as vertical, the intersection grid and every line
/// cluster lack the two column edges a cell needs; leftover-rule detection only
/// runs beside a found table; painted-cell recovery needs at least
/// `min_table_cells` paths; wide recovery needs vertical source rules. A page
/// whose only rulings are a running header and footer rule is the common case. ~keep
fn rulings_cannot_bound_a_cell<const N: usize>(
    configs: [&TableDetectionConfig; N],
    lines: &[crate::elements::PathContent],
) -> bool {
    configs.iter().all(|config| is_line_only(config))
        && (lines.is_empty()
            || (configs.iter().all(|config| lines.len() < config.min_table_cells)
                && lines.iter().all(|line| {
                    line.is_horizontal_line(RULE_AXIS_TOLERANCE) && !line.is_vertical_line(RULE_AXIS_TOLERANCE)
                })
                && !source_spanned_rules_present(lines)))
}

fn wide_ruled_ownership(
    table: &Table,
    config: &TableDetectionConfig,
    spans: &[crate::layout::TextSpan],
    lines: &[crate::elements::PathContent],
    page_bounds: impl FnOnce() -> Option<crate::geometry::Rect>,
) -> Option<PaintedCellOwnership> {
    if !is_line_only(config)
        || table.col_count > config.max_table_columns
        || !within_page(table, page_bounds())
        || looks_like_prose_table(table)
    {
        return None;
    }
    certify_source_spanned_wide_table(table, spans, lines)
}

fn recover_wide_source_table(
    config: &TableDetectionConfig,
    (spans, lines, shared): PageSources<'_>,
    page_bounds: impl FnOnce() -> Option<crate::geometry::Rect>,
) -> Option<RuledSourceTables> {
    // The last two checks are cost gates: recovery runs on every page whose ruled routes are empty. ~keep
    if !is_line_only(config)
        || config.max_table_columns != DEFAULT_MAX_TABLE_COLUMNS
        || !source_spanned_work_fits(spans, lines)
        || !source_spanned_rules_present(lines)
    {
        return None;
    }
    let page = page_bounds()?;
    let mut retry = config.clone();
    retry.max_table_columns = MAX_SOURCE_SPANNED_COLUMNS;
    let tables = detect_tables_without_painted_recovery(spans, lines, &retry, shared);
    let [table] = <[Table; 1]>::try_from(tables).ok()?;
    if table.col_count <= config.max_table_columns || !within_page(&table, Some(page)) || looks_like_prose_table(&table)
    {
        return None;
    }
    let mut ownership = certify_source_spanned_wide_table(&table, spans, lines)?;
    ownership.replaces_empty_ruled_route = true;
    Some((vec![table], Some(ownership)))
}

fn within_page(table: &Table, page: Option<crate::geometry::Rect>) -> bool {
    table
        .bbox
        .zip(page)
        .is_some_and(|(table, page)| page.contains_rect(&table))
}

/// Whether a ruled detection is a real grid that does not read as prose. A grid whose every
/// cell painted rules close is judged without the lowercase-start signal, whose premise (a
/// column boundary inferred mid-clause) a drawn cell edge rules out.
fn is_public_ruled_table(table: &Table, lines: &[crate::elements::PathContent]) -> bool {
    table.is_real_grid()
        && (!looks_like_prose_table(table) || (!looks_like_prose_closed_grid(table) && every_cell_closed(table, lines)))
}

fn certify_empty_legacy_routes<const N: usize>(
    results: &mut [RuledSourceTables; N],
    configs: [&TableDetectionConfig; N],
    (spans, lines, shared): PageSources<'_>,
) {
    let candidates = results
        .iter_mut()
        .filter_map(|(_, evidence)| evidence.as_mut())
        .filter(|evidence| evidence.double_rule);
    // An empty current tier alone cannot prove the same tier did not cover the page before recovery.
    let mut candidates = candidates.peekable();
    if candidates.peek().is_some()
        && configs.iter().all(|config| {
            !detect_tables_without_painted_recovery(spans, lines, config, shared)
                .iter()
                .any(|table| is_public_ruled_table(table, lines))
        })
    {
        for evidence in candidates {
            evidence.replaces_empty_ruled_route = true;
        }
    }
}

#[cfg(test)]
#[path = "source_ownership/wide_admission_tests.rs"]
mod wide_admission_tests;

#[cfg(test)]
#[path = "source_ownership/ruling_gate_tests.rs"]
mod ruling_gate_tests;

#[cfg(test)]
#[path = "source_ownership/closed_grid_tests.rs"]
mod closed_grid_tests;
