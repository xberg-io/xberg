//! Detection of tables bounded by horizontal rules alone: the rules bound the regions and the text
//! edges define the columns.

use super::{
    Edge, TableDetectionConfig, UnionFind, consolidate_adjacent_table_fragments_with_tol, detect_tables_from_spans,
    extract_edges, is_valid_table, median_fragment_row_height, snap_and_merge,
};
use crate::layout::text_block::TextSpan;
use crate::structure::table_extractor::Table;

/// True when the page carries vertical-ruling evidence that should route
/// table detection through the grid pipelines instead of the
/// horizontal-rule-bounded fallback.
///
/// A vertical line counts as RULING evidence only when its drawn bar
/// crosses at least TWO of the horizontal rules: a ruling vertical bounds
/// cells BETWEEN row rules, so it spans from one rule to another (a
/// stroke-width-encoded column bar crosses every row rule of its table).
/// Anything that crosses fewer says nothing about how the page's tables
/// are ruled: an isolated heavy-stroked speck (tick mark, list dash)
/// crosses nothing, and the short dash segments of a decorative dashed
/// BOX border cross at most the one rule their box happens to overlap.
/// Both were disabling the horizontal-rule fallback page-wide, which is
/// precisely what scattered booktabs tables on pages carrying a
/// dash-bordered affiliation box. Rectangles (decomposed into edges) keep
/// their pre-existing veto.
fn has_vertical_ruling_evidence(lines: &[crate::elements::PathContent], h_edges: &[Edge]) -> bool {
    const LINE_AXIS_TOL: f32 = 2.0;
    lines.iter().any(|path| {
        if path.is_horizontal_line(LINE_AXIS_TOL) {
            return false;
        }
        if path.is_vertical_line(LINE_AXIS_TOL) {
            let r = path.rendered_bbox();
            // Count DISTINCT rule levels crossed, not raw edges: one dashed
            // rule is several collinear edges at the same y, and a border
            // "joint" speck sitting on it would otherwise read as crossing
            // two rules while touching only one. ~keep
            let mut crossed_ys: Vec<f32> = h_edges
                .iter()
                .filter(|h| r.y <= h.coord && (r.y + r.height) >= h.coord && (r.x + r.width) >= h.start && r.x <= h.end)
                .map(|h| h.coord)
                .collect();
            crossed_ys.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
            crossed_ys.dedup_by(|a, b| (*a - *b).abs() <= LINE_AXIS_TOL);
            return crossed_ys.len() >= 2;
        }
        path.is_rectangle()
    })
}

/// Group wide H-edges into x-range-coherent FAMILIES, in emission order,
/// so only rules that could bound the same table ever pair up. This fixes
/// two failure shapes in one move: a page of scattered fraction bars never
/// forms a family (no fake table from unrelated equation rules), and a
/// decorative dashed border whose y-position interleaves a real table's
/// rules lands in its own family instead of splitting the table's rules
/// apart in the adjacent-pair walk (which silently dropped the table on
/// real dash-boxed pages).
pub(super) fn x_coherent_rule_families<'a>(wide: &[&'a Edge]) -> Vec<Vec<&'a Edge>> {
    // A table's boundary rules line up: booktabs top/sub-header/bottom
    // rules share their x-range to within a point (overlap/union ≈ 1.0),
    // while unrelated wide strokes — displayed-equation fraction bars,
    // decorative borders — share at most a common left margin
    // (overlap/union ≲ 0.8 even when x-starts coincide, since widths
    // differ). 0.85 splits the two populations with margin on both sides. ~keep
    const X_COHERENCE: f32 = 0.85;

    let mut uf = UnionFind::new(wide.len());
    for i in 0..wide.len() {
        for j in (i + 1)..wide.len() {
            let (a, b) = (wide[i], wide[j]);
            let overlap = a.end.min(b.end) - a.start.max(b.start);
            let union = a.end.max(b.end) - a.start.min(b.start);
            if union > 0.0 && overlap / union >= X_COHERENCE {
                uf.union(i, j);
            }
        }
    }
    // Keyed by union-find root in a BTreeMap, not a HashMap: HashMap iteration
    // order is randomized per process, and the sort below cannot recover from
    // that on its own. Families are grouped by X-RANGE COHERENCE, so `coord`
    // (the Y of a horizontal rule) is not unique across families — two rule
    // families side by side, or a decorative border sharing a table's top-rule
    // Y, tie on `a[0].coord`. `sort_by` is stable, so a tie leaves the input
    // order intact, and with a HashMap that input order is per-process random:
    // the two families then emit their tables in a different order each run,
    // which reorders the rendered table blocks in the assembled page text.
    // The BTreeMap makes the collected order deterministic; the root tiebreak
    // makes the emitted order a total order over the families, so it depends
    // only on page geometry and edge input order. Each family's `Vec` is pushed
    // in ascending `wide` index order, so `a[0]` is still the family's first
    // rule and non-tied pages sort exactly as before (byte-identical). ~keep
    let mut families: std::collections::BTreeMap<usize, Vec<&'a Edge>> = std::collections::BTreeMap::new();
    for (i, e) in wide.iter().enumerate() {
        families.entry(uf.find(i)).or_default().push(e);
    }
    let mut families: Vec<(usize, Vec<&'a Edge>)> = families.into_iter().collect();
    families.sort_by(|(root_a, a), (root_b, b)| {
        crate::utils::safe_float_cmp(a[0].coord, b[0].coord).then_with(|| root_a.cmp(root_b))
    });
    families.into_iter().map(|(_root, f)| f).collect()
}

/// Spans of one rule-bounded band that pass the containment and
/// letter-spacing guards, or `None` when the band cannot hold a table.
fn rule_band_spans(
    spans: &[TextSpan],
    y_top: f32,
    y_bot: f32,
    x_overlap_start: f32,
    x_overlap_end: f32,
) -> Option<Vec<TextSpan>> {
    let pad = 2.0;
    let mut region_spans: Vec<TextSpan> = Vec::new();
    let mut outside_width = 0.0f32;
    let mut inside_width = 0.0f32;
    for s in spans {
        let cy = s.bbox.center().y;
        if cy > y_top + pad || cy < y_bot - pad {
            continue;
        }
        let cx = s.bbox.center().x;
        if cx >= x_overlap_start - pad && cx <= x_overlap_end + pad {
            inside_width += s.bbox.width.max(0.0);
            region_spans.push(s.clone());
        } else {
            outside_width += s.bbox.width.max(0.0);
        }
    }

    if region_spans.is_empty() {
        return None;
    }

    // A pair of rules bounds a table only if the band's text is
    // horizontally CONTAINED by the rules: a table's boundary
    // rules span the rows they rule, while a fraction bar floats
    // inside surrounding math that continues to its left and
    // right (relation symbols, equation numbers). X-range-coherent
    // vinculums from an aligned multi-step derivation pass the
    // family check above, but the text spilling past the bars
    // gives them away — when a third of the band's text mass lies
    // outside the rules, they don't bound anything. (Division-free
    // so a band of zero-width spans compares 0 > 0 instead of
    // taking a NaN branch.) ~keep
    if outside_width > (outside_width + inside_width) * 0.3 {
        return None;
    }

    // Letter-spaced monospace guard: framed code and console
    // listings (zines, technical reports) draw each glyph on a
    // terminal-font grid, so the band's "words" are mostly single
    // characters whose aligned x positions look exactly like
    // column boundaries — identifiers shatter into single letters
    // (`s e g f a u l t`), addresses into single digits
    // (`0 0 : 1 4`). A real table's cells are words and numbers:
    // one-third single LETTERS or one-half single characters of
    // any kind is spread-out text, not a grid. (The digit
    // threshold is the looser of the two so genuine single-digit
    // table columns, which sit among multi-char label cells, stay
    // under it.) ~keep
    let word_count = region_spans.len();
    let mut single_any = 0usize;
    let mut single_alpha = 0usize;
    for rs in &region_spans {
        let mut chars = rs.text.trim().chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            single_any += 1;
            if c.is_alphabetic() {
                single_alpha += 1;
            }
        }
    }
    if word_count > 0 && (single_alpha * 3 >= word_count || single_any * 2 >= word_count) {
        return None;
    }

    Some(region_spans)
}

fn detect_rule_run(spans: &[TextSpan], run: Option<(f32, f32, f32, f32)>, config: &TableDetectionConfig) -> Vec<Table> {
    run.and_then(|(top, bot, x0, x1)| rule_band_spans(spans, top, bot, x0, x1))
        .map(|region| detect_tables_from_spans(&region, config))
        .unwrap_or_default()
}

fn is_single_text_line(spans: &[TextSpan]) -> bool {
    let line_h = spans.iter().map(|s| s.bbox.height).fold(0.0f32, f32::max);
    let (lo, hi) = spans.iter().fold((f32::MAX, f32::MIN), |(lo, hi), s| {
        let cy = s.bbox.center().y;
        (lo.min(cy), hi.max(cy))
    });
    hi - lo <= line_h * 0.5
}

/// Detect tables in regions bounded by horizontal rules (H-lines) when no vertical
/// lines are present.  Groups H-edges by Y-position to find horizontal table
/// boundaries, then runs text-edge detection on the spans within each bounded
/// region.  This is the "H-lines define regions, text defines columns" hybrid.
fn detect_tables_from_horizontal_rules(
    spans: &[TextSpan],
    h_edges: &[Edge],
    config: &TableDetectionConfig,
) -> Vec<Table> {
    const MIN_RULE_WIDTH: f32 = 100.0;
    const Y_SNAP: f32 = 4.0;

    let wide: Vec<&Edge> = h_edges.iter().filter(|e| (e.end - e.start) >= MIN_RULE_WIDTH).collect();
    if wide.len() < 2 {
        return Vec::new();
    }

    let families = x_coherent_rule_families(&wide);

    let mut tables = Vec::new();

    for family in &families {
        let mut y_coords: Vec<f32> = Vec::new();
        for e in family {
            let merged = y_coords.iter_mut().find(|y| (e.coord - **y).abs() <= Y_SNAP);
            if merged.is_none() {
                y_coords.push(e.coord);
            }
        }
        y_coords.sort_by(|a, b| crate::utils::safe_float_cmp(*b, *a));
        // ~keep

        if y_coords.len() < 2 {
            continue;
        }

        let x_range_for_y = |target_y: f32| -> (f32, f32) {
            let mut min_x = f32::MAX;
            let mut max_x = f32::MIN;
            for e in family {
                if (e.coord - target_y).abs() <= Y_SNAP {
                    if e.start < min_x {
                        min_x = e.start;
                    }
                    if e.end > max_x {
                        max_x = e.end;
                    }
                }
            }
            (min_x, max_x)
        };

        // A band holding one text line is too short for a table on its own:
        // a booktabs header above the midrule, or a table ruled under every
        // row. Consecutive one-line bands join the band below them. ~keep
        let mut run: Option<(f32, f32, f32, f32)> = None;
        for pair in y_coords.windows(2) {
            let y_top = pair[0];
            let y_bot = pair[1];
            let (x1_start, x1_end) = x_range_for_y(y_top);
            let (x2_start, x2_end) = x_range_for_y(y_bot);
            let x_start = x1_start.max(x2_start);
            let x_end = x1_end.min(x2_end);
            if x_end - x_start < MIN_RULE_WIDTH {
                tables.append(&mut detect_rule_run(spans, run.take(), config));
                continue;
            }
            let Some(band) = rule_band_spans(spans, y_top, y_bot, x_start, x_end) else {
                tables.append(&mut detect_rule_run(spans, run.take(), config));
                continue;
            };
            let joined = match run.take() {
                Some((top, _, x0, x1)) => (top, y_bot, x0.min(x_start), x1.max(x_end)),
                None => (y_top, y_bot, x_start, x_end),
            };
            if is_single_text_line(&band) {
                run = Some(joined);
                continue;
            }
            let mut detected = detect_rule_run(spans, Some(joined), config);
            if detected.is_empty() && joined.0 != y_top {
                tables.append(&mut detect_rule_run(
                    spans,
                    Some((joined.0, y_top, joined.2, joined.3)),
                    config,
                ));
                detected = detect_tables_from_spans(&band, config);
            }
            tables.append(&mut detected);
        }
        tables.append(&mut detect_rule_run(spans, run, config));
    }

    // Two families can bracket the same text — a dash-bordered decorative
    // box drawn around (or through) a ruled table gives both the box's
    // border family and the table's rule family a region over the same
    // rows, and each detects its own copy. Keep the TIGHTER detection when
    // two overlap: the looser region also swallows neighbouring lines
    // (footnotes, captions) as junk rows. ~keep
    let mut keep: Vec<bool> = vec![true; tables.len()];
    for i in 0..tables.len() {
        for j in (i + 1)..tables.len() {
            if !keep[i] || !keep[j] {
                continue;
            }
            let (Some(a), Some(b)) = (tables[i].bbox, tables[j].bbox) else {
                continue;
            };
            let ov_w = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
            let ov_h = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
            if ov_w <= 0.0 || ov_h <= 0.0 {
                continue;
            }
            let ov_area = ov_w * ov_h;
            let min_area = (a.width * a.height).min(b.width * b.height);
            if min_area > 0.0 && ov_area / min_area > 0.5 {
                if a.width * a.height >= b.width * b.height {
                    keep[i] = false;
                } else {
                    keep[j] = false;
                }
            }
        }
    }
    let mut it = keep.iter();
    tables.retain(|_| *it.next().unwrap_or(&true));

    tables
}

/// H-rule bounded detection: horizontal lines bound the table regions and
/// text edges define the columns. Pages with vertical ruling are left to the
/// grid detectors.
fn tables_from_horizontal_rules(
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
    config: &TableDetectionConfig,
) -> Vec<Table> {
    tables_from_horizontal_edges(spans, lines, extract_edges(lines).0, config)
}

/// `h_edges` are the horizontal edges `extract_edges(lines)` yields.
pub(super) fn tables_from_horizontal_edges(
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
    mut h_edges: Vec<Edge>,
    config: &TableDetectionConfig,
) -> Vec<Table> {
    if h_edges.is_empty() || has_vertical_ruling_evidence(lines, &h_edges) {
        return Vec::new();
    }
    snap_and_merge(&mut h_edges);
    let mut tables = detect_tables_from_horizontal_rules(spans, &h_edges, config);
    // A logical table ruled between row *bands* (a rule under the
    // header, or between groups of rows) is emitted here as one
    // fragment per band. Merge vertically-adjacent same-column
    // fragments BEFORE the min-row filter so a table cut into e.g. a
    // [3, 2] pair rejoins into [5] instead of losing its short band to
    // the guard below. Bands sit ~one inter-row pitch apart (the rule
    // stroke + leading), so scale the vertical tolerance to the
    // fragments' median row height rather than the abutting-fragment
    // default. Safety rests on the unchanged column gating in
    // `can_merge_tables` (equal col_count + matched X-start/width): a
    // lone spurious 2-row prose strip has no same-column neighbour, so
    // it stays short and is still dropped — the guard's intent holds. ~keep
    let row_h = median_fragment_row_height(&tables);
    let y_tol = (row_h * 1.5).max(3.0);
    tables = consolidate_adjacent_table_fragments_with_tol(tables, 2.0, y_tol);
    // H-rule bounded detection lacks vertical-line evidence —
    // columns come from text-edge clustering alone (same shape as
    // the text-only fallback in `detect_tables_with_lines`).  Two-row results are
    // virtually always prose that happens to live between
    // decorative rules (annotation underlines, page borders);
    // require three rows of evidence before promoting. ~keep
    tables.retain(|t| t.rows.len() >= 3);
    tables
}

/// Runs H-rule detection on the rules no found table covers, so a rules-only
/// table survives beside a gridded one on the same page.
pub(super) fn tables_from_leftover_rules(
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
    found: &[Table],
    config: &TableDetectionConfig,
) -> Vec<Table> {
    let claimed: Option<Vec<crate::geometry::Rect>> = found.iter().map(|t| t.bbox).collect();
    let Some(claimed) = claimed.filter(|c| !c.is_empty()) else {
        return Vec::new();
    };
    let free = |r: &crate::geometry::Rect| !claimed.iter().any(|c| c.intersects(r));
    let free_lines: Vec<_> = lines.iter().filter(|p| free(&p.rendered_bbox())).cloned().collect();
    tables_from_horizontal_rules(spans, &free_lines, config)
        .into_iter()
        .filter(|t| is_valid_table(t) && t.bbox.as_ref().is_some_and(free))
        .collect()
}
