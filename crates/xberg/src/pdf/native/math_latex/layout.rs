//! Spelling a formula's pieces as LaTeX from their layout: the axis row, scripts hung on
//! their bases, numerators over denominators, limits, accents and radicals.

use super::glyphs::{MathFont, is_relation, spell_glyph};
use super::{
    ACCENT_SHARE, AXIS_OVERLAP_EM, BASE_REACH_EM, CLUSTER_GAP_EM, COLLISION_SHARE, FRACTION_LEFT_GAP_EM,
    FRACTION_OFFSET_EM, LIMIT_OFFSET_EM, LIMIT_SHARE, MAX_DEPTH, OFF_AXIS_EM, Piece, SAME_ROW_EM, SCRIPT_REACH_EM,
    SCRIPT_SIZE_RATIO, STACK_SHARE, STRUCTURE_OFFSET_EM, axis_row, contains, glyphs, is_label_line,
};

/// LaTeX writer that separates a command word from a following letter.
#[derive(Default)]
struct Tex {
    out: String,
    after_command: bool,
}

impl Tex {
    fn push(&mut self, tex: &str, command: bool) {
        if tex.is_empty() {
            return;
        }
        if self.after_command && tex.starts_with(|c: char| c.is_ascii_alphabetic()) {
            self.out.push(' ');
        }
        self.out.push_str(tex);
        self.after_command = command;
    }

    fn raw(&mut self, tex: &str) {
        self.out.push_str(tex);
        self.after_command = false;
    }
}

/// Spell a span's text; upright operator names become their commands.
fn spell_text(tex: &mut Tex, text: &str, font: Option<MathFont>) {
    let mut chars = text.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if font.is_none() && c.is_ascii_alphabetic() {
            let mut end = start + c.len_utf8();
            while let Some(&(next, letter)) = chars.peek() {
                if !letter.is_ascii_alphabetic() {
                    break;
                }
                end = next + letter.len_utf8();
                chars.next();
            }
            let word = &text[start..end];
            if glyphs::OPERATOR_NAMES.contains(&word) {
                tex.push(&format!("\\{word}"), true);
            } else if word.len() > 1 {
                tex.push(&format!("\\mathrm{{{word}}}"), false);
            } else {
                tex.push(word, false);
            }
            continue;
        }
        let spelling = spell_glyph(c, font);
        tex.push(&spelling.tex, spelling.command);
    }
}

fn spell_piece(piece: &Piece<'_>) -> (String, bool) {
    let mut tex = Tex::default();
    spell_text(&mut tex, piece.text, piece.font());
    (tex.out, tex.after_command)
}

enum ItemKind<'p, 'a> {
    Base(&'p Piece<'a>),
    Fraction(Vec<&'p Piece<'a>>, Vec<&'p Piece<'a>>),
    Limits(Vec<&'p Piece<'a>>, Vec<&'p Piece<'a>>),
    /// The empty base `{}` of a script cluster no glyph of the row is near enough to carry.
    Orphan,
}

/// One element of a formula row with the scripts it carries.
struct Item<'p, 'a> {
    x0: f32,
    x1: f32,
    kind: ItemKind<'p, 'a>,
    accents: Vec<&'static str>,
    subscripts: Vec<&'p Piece<'a>>,
    superscripts: Vec<&'p Piece<'a>>,
}

impl<'p, 'a> Item<'p, 'a> {
    fn new(x0: f32, x1: f32, kind: ItemKind<'p, 'a>) -> Self {
        Self {
            x0,
            x1,
            kind,
            accents: Vec::new(),
            subscripts: Vec::new(),
            superscripts: Vec::new(),
        }
    }

    fn is_big_operator(&self) -> bool {
        matches!(self.kind, ItemKind::Base(piece) if piece.text.trim_end().ends_with(['∑', '∏', '∫', '⋃', '⋂', '∐', '∮']))
    }
}

/// Spell a group of pieces as one LaTeX expression, or `None` when axis glyphs are drawn
/// over each other: two rows mixed into one, which the caller keeps as source text.
///
/// A script cluster with no base in reach is written on an empty base (`{}^{2}`) where it
/// stands, and a fraction part that spells to nothing stays an empty group: keeping the
/// source text for those left whole display formulas (arXiv 1602.03238's, whose integral
/// signs and limits sit off the axis with no base) as a scatter of loose glyphs. ~keep
pub(super) fn group_tex(pieces: &[&Piece<'_>], depth: usize) -> Option<String> {
    let visible: Vec<&Piece<'_>> = pieces.iter().copied().filter(|piece| !piece.is_blank()).collect();
    if visible.is_empty() {
        return Some(String::new());
    }
    if depth >= MAX_DEPTH {
        return Some(flat_tex(&visible));
    }
    let size = visible.iter().map(|piece| piece.size).fold(0.0_f32, f32::max);
    let (accents, glyphs) = split_accents(&visible, size);
    let Some(axis) = axis_row(&glyphs) else {
        return Some(flat_tex(&visible));
    };
    if axis_glyphs_collide(&axis) {
        return None;
    }
    let base = axis[0].base;
    let rest: Vec<&Piece<'_>> = glyphs.iter().copied().filter(|piece| !contains(&axis, piece)).collect();
    let nested = |piece: &Piece<'_>| nested_script_side(piece, &rest, &axis, base, size);
    let on_axis = |piece: &Piece<'_>| {
        nested(piece).is_none()
            && ((piece.base - base).abs() <= size * OFF_AXIS_EM
                || (piece.radical && covers_axis_radicand(piece, &axis, &glyphs, size)))
    };
    let side = |piece: &Piece<'_>| nested(piece).or_else(|| (!on_axis(piece)).then_some(piece.base > base));
    let mut items: Vec<Item<'_, '_>> = axis
        .iter()
        .copied()
        .chain(rest.iter().copied().filter(|piece| on_axis(piece)))
        .map(|piece| Item::new(piece.x0, piece.x1, ItemKind::Base(piece)))
        .collect();
    for item in &mut items {
        if let ItemKind::Base(piece) = item.kind {
            item.accents = accents
                .iter()
                .filter(|(target, _)| std::ptr::eq(*target, piece))
                .map(|(_, command)| *command)
                .collect();
        }
    }
    let above = clusters(rest.iter().copied().filter(|piece| side(piece) == Some(true)), size);
    let below = clusters(rest.iter().copied().filter(|piece| side(piece) == Some(false)), size);
    let (above, below) = pair_stacks(&mut items, above, below, &axis, base, size);
    if !attach_scripts(&mut items, above, below, size) {
        return None;
    }
    write_items(&items, depth)
}

/// The side of the axis (`true` above) of the script `piece` scripts, when `piece` is a script of
/// a script: script-size, on the axis band where [`group_tex`] would take it for an operator,
/// right after an off-axis script no larger than it with no axis glyph between them, and shifted
/// from that script toward the axis. TeX raises the `+` of `c_{K^{+}}` or the `-` of `u_{k^{-}}`
/// from its lowered index to about the axis baseline, where it would read as an operator after
/// the subscript (`c_{K}+`). A script that stays off the axis is clustered with its base as it
/// stands, and one beyond the band belongs to another row, not to the script before it.
fn nested_script_side(
    piece: &Piece<'_>,
    rest: &[&Piece<'_>],
    axis: &[&Piece<'_>],
    base: f32,
    size: f32,
) -> Option<bool> {
    if piece.size > size * SCRIPT_SIZE_RATIO
        || piece.radical
        || !is_nested_sign(piece)
        || (piece.base - base).abs() > size * OFF_AXIS_EM
    {
        return None;
    }
    rest.iter()
        .copied()
        .filter(|parent| {
            let parent_rise = parent.base - base;
            let rise = piece.base - parent.base;
            !std::ptr::eq(*parent, piece)
                && parent.size <= size * SCRIPT_SIZE_RATIO
                && piece.size <= parent.size
                && parent_rise.abs() > size * OFF_AXIS_EM
                && piece.x0 >= parent.x1 - size * AXIS_OVERLAP_EM
                && piece.x0 - parent.x1 <= size * CLUSTER_GAP_EM
                && rise.abs() > parent.size * STRUCTURE_OFFSET_EM
                && rise.signum() != parent_rise.signum()
                && (piece.base - base).abs() < parent_rise.abs()
                && !axis
                    .iter()
                    .copied()
                    // `group_tex` reads a glyph of the axis band as a base item even when it is
                    // smaller than the axis row, so one between the script and the sign keeps the
                    // sign on the base row (`x_{i}y+`, not `x_{i^{+}}y`). ~keep
                    .chain(
                        rest.iter()
                            .copied()
                            .filter(|glyph| (glyph.base - base).abs() <= size * OFF_AXIS_EM),
                    )
                    .any(|glyph| glyph.overlap(parent.x1, piece.x0) > size * AXIS_OVERLAP_EM)
        })
        .min_by(|a, b| (piece.x0 - a.x1).total_cmp(&(piece.x0 - b.x1)))
        .map(|parent| parent.base > base)
}

/// Whether the piece is a sign, the only thing a script of a script can be here: `+`, `−` or
/// `-`, `±`, `∓`. A digit or a prime set in the axis band after a script belongs to the base row
/// instead (`R_{\omega}'''`, the `1` over `2` of `f_{j+\frac{1}{2}}`'s index).
fn is_nested_sign(piece: &Piece<'_>) -> bool {
    matches!(piece.text.trim(), "+" | "−" | "-" | "±" | "∓")
}

/// Whether the axis row carries the radicand of a radical sign drawn off the axis: a glyph of
/// the row, or another radical sign that has it in turn, starts right after it. A radical
/// over a fraction part has its radicand in that part.
fn covers_axis_radicand(radical: &Piece<'_>, axis: &[&Piece<'_>], glyphs: &[&Piece<'_>], size: f32) -> bool {
    let reach = |from: &Piece<'_>, to: &Piece<'_>| {
        to.x0 >= from.x1 - size * AXIS_OVERLAP_EM && to.x0 - from.x1 <= size * CLUSTER_GAP_EM
    };
    let mut current = radical;
    for _ in 0..MAX_DEPTH {
        if axis.iter().any(|glyph| reach(current, glyph)) {
            return true;
        }
        match glyphs
            .iter()
            .copied()
            .find(|next| next.radical && !std::ptr::eq(*next, current) && reach(current, next))
        {
            Some(next) => current = next,
            None => return false,
        }
    }
    false
}

/// Two axis glyphs sharing most of their width: one row drawn over another, not a formula.
fn axis_glyphs_collide(axis: &[&Piece<'_>]) -> bool {
    axis.windows(2).any(|pair| {
        let narrower = pair[0].width().min(pair[1].width());
        narrower > 0.0 && pair[0].overlap(pair[1].x0, pair[1].x1) > narrower * COLLISION_SHARE
    })
}

fn flat_tex(pieces: &[&Piece<'_>]) -> String {
    let mut sorted = pieces.to_vec();
    sorted.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    let mut tex = Tex::default();
    for piece in sorted {
        spell_text(&mut tex, piece.text, piece.font());
    }
    tex.out
}

/// Accent glyphs drawn over a base glyph, as (base, command), and the remaining glyphs.
fn split_accents<'p, 'a>(
    pieces: &[&'p Piece<'a>],
    size: f32,
) -> (Vec<(&'p Piece<'a>, &'static str)>, Vec<&'p Piece<'a>>) {
    let mut accents = Vec::new();
    let mut glyphs = Vec::new();
    for &piece in pieces {
        let target = piece.accent().and_then(|command| {
            pieces
                .iter()
                .copied()
                .filter(|other| {
                    other.accent().is_none()
                        && other.overlap(piece.x0, piece.x1) >= piece.width() * ACCENT_SHARE
                        && piece.base >= other.base - size * STRUCTURE_OFFSET_EM
                        && piece.base <= other.base + size
                })
                .min_by(|a, b| (piece.base - a.base).total_cmp(&(piece.base - b.base)))
                .map(|other| (other, command))
        });
        match target {
            Some(accent) => accents.push(accent),
            None => glyphs.push(piece),
        }
    }
    (accents, glyphs)
}

/// Group off-axis pieces into runs of one baseline (a script, a numerator, a limit).
fn clusters<'p, 'a>(pieces: impl Iterator<Item = &'p Piece<'a>>, size: f32) -> Vec<Vec<&'p Piece<'a>>>
where
    'a: 'p,
{
    let mut sorted: Vec<&'p Piece<'a>> = pieces.collect();
    sorted.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    let mut clusters: Vec<Vec<&'p Piece<'a>>> = Vec::new();
    for piece in sorted {
        match clusters.last_mut() {
            Some(cluster)
                if piece.x0 - extent(cluster).1 <= size * CLUSTER_GAP_EM
                    && (piece.base - cluster[0].base).abs() <= size * SAME_ROW_EM =>
            {
                cluster.push(piece);
            }
            _ => clusters.push(vec![piece]),
        }
    }
    clusters
}

fn extent(pieces: &[&Piece<'_>]) -> (f32, f32) {
    pieces
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(x0, x1), piece| {
            (x0.min(piece.x0), x1.max(piece.x1))
        })
}

type Clusters<'p, 'a> = Vec<Vec<&'p Piece<'a>>>;

/// Pair numerators with denominators (and upper with lower limits) that stand in a gap of
/// the axis; returns the clusters left unpaired.
fn pair_stacks<'p, 'a>(
    items: &mut Vec<Item<'p, 'a>>,
    above: Clusters<'p, 'a>,
    mut below: Clusters<'p, 'a>,
    axis: &[&Piece<'_>],
    base: f32,
    size: f32,
) -> (Clusters<'p, 'a>, Clusters<'p, 'a>) {
    let mut unpaired_above = Vec::new();
    for upper in above {
        let lowest = upper.iter().map(|piece| piece.base).fold(f32::INFINITY, f32::min);
        let partner = (lowest >= base + size * FRACTION_OFFSET_EM)
            .then(|| {
                below
                    .iter()
                    .position(|lower| stacks_with(&upper, lower, axis, items, base, size))
            })
            .flatten();
        let Some(index) = partner else {
            unpaired_above.push(upper);
            continue;
        };
        let lower = below.remove(index);
        let highest = lower.iter().map(|piece| piece.base).fold(f32::NEG_INFINITY, f32::max);
        let small = upper
            .iter()
            .chain(&lower)
            .all(|piece| piece.size <= size * SCRIPT_SIZE_RATIO);
        let far = lowest > base + size * LIMIT_OFFSET_EM && highest < base - size * LIMIT_OFFSET_EM;
        let (x0, x1) = (
            extent(&upper).0.min(extent(&lower).0),
            extent(&upper).1.max(extent(&lower).1),
        );
        let kind = if small && far {
            ItemKind::Limits(upper, lower)
        } else {
            ItemKind::Fraction(upper, lower)
        };
        items.push(Item::new(x0, x1, kind));
    }
    items.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    (unpaired_above, below)
}

fn stacks_with(
    upper: &[&Piece<'_>],
    lower: &[&Piece<'_>],
    axis: &[&Piece<'_>],
    items: &[Item<'_, '_>],
    base: f32,
    size: f32,
) -> bool {
    let highest = lower.iter().map(|piece| piece.base).fold(f32::NEG_INFINITY, f32::max);
    if highest > base - size * FRACTION_OFFSET_EM {
        return false;
    }
    let (upper_x0, upper_x1) = extent(upper);
    let (lower_x0, lower_x1) = extent(lower);
    let shared = upper_x1.min(lower_x1) - upper_x0.max(lower_x0);
    if shared <= STACK_SHARE * (upper_x1 - upper_x0).min(lower_x1 - lower_x0) {
        return false;
    }
    let (x0, x1) = (upper_x0.min(lower_x0), upper_x1.max(lower_x1));
    if axis.iter().any(|glyph| glyph.overlap(x0, x1) > size * AXIS_OVERLAP_EM) {
        return false;
    }
    // A script stack hugs its base; a fraction keeps the null delimiter space from it. ~keep
    let left_edge = items
        .iter()
        .filter(|item| matches!(item.kind, ItemKind::Base(_)) && item.x1 <= x0 + size * AXIS_OVERLAP_EM)
        .map(|item| item.x1)
        .fold(f32::NEG_INFINITY, f32::max);
    x0 - left_edge >= size * FRACTION_LEFT_GAP_EM
}

/// Hang each unpaired cluster on the item it scripts; a cluster with no base in reach gets an
/// [`ItemKind::Orphan`] base at its own position. `false` when such a cluster is a full-size
/// problem label (`(18)`, `14.`): the label of an exercise whose fraction did not pair, not a
/// script, so the group cannot be spelled.
fn attach_scripts<'p, 'a>(
    items: &mut Vec<Item<'p, 'a>>,
    above: Clusters<'p, 'a>,
    below: Clusters<'p, 'a>,
    size: f32,
) -> bool {
    let mut orphans = Vec::new();
    let sides = above
        .into_iter()
        .map(|cluster| (cluster, true))
        .chain(below.into_iter().map(|c| (c, false)));
    for (cluster, superscript) in sides {
        let (x0, x1) = extent(&cluster);
        let operator = items
            .iter()
            .position(|item| item.is_big_operator() && x1.min(item.x1) - x0.max(item.x0) > LIMIT_SHARE * (x1 - x0));
        let target = operator.or_else(|| items.iter().rposition(|item| item.x0 <= x0 + size * BASE_REACH_EM));
        match target {
            Some(index) if x0 - items[index].x1 <= size * SCRIPT_REACH_EM => {
                let item = &mut items[index];
                let side = if superscript {
                    &mut item.superscripts
                } else {
                    &mut item.subscripts
                };
                side.extend(cluster);
            }
            _ => {
                let full_size = cluster.iter().all(|piece| piece.size > size * SCRIPT_SIZE_RATIO);
                if full_size && is_label_line(&cluster) {
                    return false;
                }
                let mut orphan = Item::new(x0, x1, ItemKind::Orphan);
                if superscript {
                    orphan.superscripts = cluster;
                } else {
                    orphan.subscripts = cluster;
                }
                orphans.push(orphan);
            }
        }
    }
    if !orphans.is_empty() {
        items.extend(orphans);
        items.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    }
    true
}

/// Spell the pieces of one script, or the two rows of a fraction set where a script goes
/// (`(log_{\epsilon}x)^{1/3}` draws `1` over `3` at a superscript's height).
fn group_scripts(pieces: &[&Piece<'_>], depth: usize) -> Option<String> {
    let Some((upper, lower)) = stacked_script_rows(pieces) else {
        return group_tex(pieces, depth + 1);
    };
    let numerator = group_tex(&upper, depth + 2)?;
    let denominator = group_tex(&lower, depth + 2)?;
    Some(format!("\\frac{{{numerator}}}{{{denominator}}}"))
}

/// The two rows of a fraction drawn where a script's base would be: one baseline above the
/// other, every piece the same size, the rows centred on each other, and no relation between
/// them. A script holding a script (`x^{2^{3}}`) has two sizes, and a row of a formula has a
/// glyph beside it; neither is read as a fraction.
fn stacked_script_rows<'p, 'a>(pieces: &[&'p Piece<'a>]) -> Option<(Vec<&'p Piece<'a>>, Vec<&'p Piece<'a>>)> {
    let size = pieces.iter().map(|piece| piece.size).fold(0.0_f32, f32::max);
    if size <= 0.0
        || pieces
            .iter()
            .any(|piece| (piece.size - size).abs() > size * 0.01 || piece.text.chars().any(is_relation))
    {
        return None;
    }
    let mut sorted = pieces.to_vec();
    sorted.sort_by(|a, b| a.base.total_cmp(&b.base));
    let mut rows: Vec<Vec<&'p Piece<'a>>> = Vec::new();
    for piece in sorted {
        match rows.last_mut() {
            Some(row) if (row[0].base - piece.base).abs() <= size * super::ROW_TOLERANCE_EM => row.push(piece),
            _ => rows.push(vec![piece]),
        }
    }
    let [lower, upper] = rows.as_slice() else {
        return None;
    };
    let rise = upper[0].base - lower[0].base;
    if rise < super::FRACTION_OFFSET_EM * size || rise > super::STACK_EM * size {
        return None;
    }
    let extent = |row: &[&'p Piece<'a>]| {
        row.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(x0, x1), piece| {
            (x0.min(piece.x0), x1.max(piece.x1))
        })
    };
    let ((lower_x0, lower_x1), (upper_x0, upper_x1)) = (extent(lower), extent(upper));
    let narrower = (lower_x1 - lower_x0).min(upper_x1 - upper_x0);
    if narrower <= 0.0 {
        return None;
    }
    let overlap = lower_x1.min(upper_x1) - lower_x0.max(upper_x0);
    let centre_offset = ((lower_x0 + lower_x1) - (upper_x0 + upper_x1)).abs() / 2.0;
    if overlap < narrower * super::STACK_SHARE || centre_offset > narrower * super::STACK_SHARE {
        return None;
    }
    Some((upper.clone(), lower.clone()))
}

fn write_items(items: &[Item<'_, '_>], depth: usize) -> Option<String> {
    let mut tex = Tex::default();
    let mut radicals = Radicals::default();
    for (index, item) in items.iter().enumerate() {
        let subscript = group_scripts(&item.subscripts, depth)?;
        let superscript = group_scripts(&item.superscripts, depth)?;
        if !radical_context_is_readable(items, index) {
            return None;
        }
        let (body, sign) = spell_item(item, &subscript, &superscript, depth)?;
        match sign {
            Some(sign) => radicals.sign(&mut tex, &sign, items, index),
            None => radicals.body(&mut tex, body, index),
        }
    }
    radicals.finish(&mut tex);
    Some(tex.out)
}

/// Radical signs whose argument is still to come: each takes the item after it, the innermost
/// last, so the braces of all of them close after that item. A sign with a degree takes the run
/// of items [`radical_argument`] gives it, up to the relation that ends it.
#[derive(Default)]
struct Radicals {
    open: usize,
    /// Last item index the innermost argument covers, when it covers more than one.
    close_after: Option<usize>,
}

impl Radicals {
    fn sign(&mut self, tex: &mut Tex, sign: &str, items: &[Item<'_, '_>], index: usize) {
        if self.open > 0 {
            tex.raw("{");
        }
        tex.push(sign, false);
        self.open += 1;
        if self.open == 1 {
            let argument = radical_argument(items, index);
            if argument.len() > 1 {
                tex.raw("{");
                self.close_after = Some(argument.end - 1);
            }
        }
    }

    /// Write one item's body inside the open signs, closing those this item completes.
    fn body(&mut self, tex: &mut Tex, body: Tex, index: usize) {
        if self.open == 0 {
            let command = body.after_command;
            tex.push(&body.out, command);
        } else if self.close_after.is_some_and(|last| index <= last) {
            tex.push(&body.out, body.after_command);
            if self.close_after == Some(index) {
                tex.raw(&"}".repeat(self.open));
                self.open = 0;
                self.close_after = None;
            }
        } else {
            tex.raw(&format!("{{{}}}{}", body.out, "}".repeat(self.open - 1)));
            self.open = 0;
        }
    }

    /// Close a sign the formula ends without an argument for.
    fn finish(&mut self, tex: &mut Tex) {
        if self.open > 0 {
            tex.raw(&format!("{{}}{}", "}".repeat(self.open - 1)));
        }
    }
}

/// Spell one item's body, and the command of a radical sign still awaiting its argument.
fn spell_item<'p, 'a>(
    item: &Item<'p, 'a>,
    subscript: &str,
    superscript: &str,
    depth: usize,
) -> Option<(Tex, Option<String>)> {
    let mut body = Tex::default();
    let sign = match &item.kind {
        ItemKind::Base(piece) => {
            let (mut spelled, command) = spell_piece(piece);
            for accent in &item.accents {
                spelled = format!("\\{accent}{{{spelled}}}");
            }
            let radical = spelled.ends_with("\\sqrt") && item.accents.is_empty();
            if radical && has_degree(item) {
                if !subscript.is_empty() {
                    return None;
                }
                Some(format!("{spelled}[{superscript}]"))
            } else if radical && !(subscript.is_empty() && superscript.is_empty()) {
                body.raw(&format!("{spelled}{{{subscript}{superscript}}}"));
                None
            } else if radical {
                Some(spelled)
            } else {
                body.push(&spelled, command && item.accents.is_empty());
                write_scripts(&mut body, subscript, superscript);
                None
            }
        }
        ItemKind::Fraction(upper, lower) => {
            let (numerator, denominator) = (group_tex(upper, depth + 1)?, group_tex(lower, depth + 1)?);
            body.raw(&format!("\\frac{{{numerator}}}{{{denominator}}}"));
            write_scripts(&mut body, subscript, superscript);
            None
        }
        ItemKind::Limits(upper, lower) => {
            let (upper, lower) = (group_tex(upper, depth + 1)?, group_tex(lower, depth + 1)?);
            body.raw(&format!("{{}}_{{{lower}}}^{{{upper}}}"));
            write_scripts(&mut body, subscript, superscript);
            None
        }
        ItemKind::Orphan => {
            body.raw("{}");
            write_scripts(&mut body, subscript, superscript);
            None
        }
    };
    Some((body, sign))
}

/// Whether the extension-font radical sign at `items[index]` can be read. A tall sign covers a
/// fraction. A sign with a degree covers the run of items up to the relation that ends it
/// ([`radical_argument`]). A small sign without a degree is read only where the item after it
/// ends the formula or a relation, punctuation or a closing delimiter follows it:
/// `\sqrt{x^2+y^2}` arrives as x, 2, +, y, 2, and the radicand is not drawn.
fn radical_context_is_readable(items: &[Item<'_, '_>], index: usize) -> bool {
    let ItemKind::Base(sign) = &items[index].kind else {
        return true;
    };
    if !sign.radical {
        return true;
    }
    let mut radicand = index + 1;
    while matches!(items.get(radicand).map(|item| &item.kind), Some(ItemKind::Base(next)) if next.radical) {
        radicand += 1;
    }
    if sign.tall {
        // A script of the sign would be written as its argument, not the fraction.
        return items[index].superscripts.is_empty()
            && items[index].subscripts.is_empty()
            && matches!(items.get(radicand).map(|item| &item.kind), Some(ItemKind::Fraction(..)));
    }
    if has_degree(&items[index]) {
        // A degree'd sign covers the run of items [`radical_argument`] gives it; the run ends
        // at a relation or punctuation, so its extent is the one the overbar has.
        return !radical_argument(items, index).is_empty();
    }
    match items.get(radicand + 1).map(|item| &item.kind) {
        None => true,
        Some(ItemKind::Base(after)) => match after.text.trim().chars().next() {
            // A decimal point or comma arrives as a span of its own between two digit spans.
            Some('.' | ',') => !matches!(
                items.get(radicand + 2).map(|item| &item.kind),
                Some(ItemKind::Base(digit)) if digit.text.trim().starts_with(|c: char| c.is_ascii_digit())
            ),
            Some(c) => ends_a_radicand(c),
            None => false,
        },
        Some(_) => false,
    }
}

/// The items a radical sign's argument covers: the item after it, or, for a sign with a degree,
/// the run of items up to the relation, punctuation or closing delimiter that ends it
/// (`\sqrt[3]{\log_{\epsilon}x}`: the overbar of a radicand is a rule the spans do not record).
/// A sign without a degree keeps one item, since `\sqrt{x^2+y^2}` and `\sqrt{x}+y` look alike.
fn radical_argument(items: &[Item<'_, '_>], index: usize) -> std::ops::Range<usize> {
    let mut start = index + 1;
    while matches!(items.get(start).map(|item| &item.kind), Some(ItemKind::Base(next)) if next.radical) {
        start += 1;
    }
    let single = start..(start + 1).min(items.len());
    if !has_degree(&items[index]) {
        return single;
    }
    let mut end = start;
    while let Some(item) = items.get(end) {
        if let ItemKind::Base(piece) = &item.kind {
            let first = piece.text.trim().chars().next();
            if piece.radical {
                break;
            }
            // A decimal point or comma arrives as a span of its own between two digit spans: it
            // belongs to the number, where one before prose or a full stop ends the radicand.
            let continues_a_number = matches!(first, Some('.' | ','))
                && matches!(
                    items.get(end + 1).map(|next| &next.kind),
                    Some(ItemKind::Base(next)) if next.text.trim().starts_with(|c: char| c.is_ascii_digit())
                );
            if first.is_some_and(ends_a_radicand) && !continues_a_number {
                break;
            }
        }
        end += 1;
    }
    if end == start { single } else { start..end }
}

/// Whether `c` can follow a radicand: a relation, punctuation or a closing delimiter.
fn ends_a_radicand(c: char) -> bool {
    glyphs::is_relation(c) || matches!(c, ')' | ']' | '}' | '.' | ',' | ';' | ':' | '⟩')
}

/// Whether a radical's superscript starts over the radical sign: its degree, where a script
/// drawn after the sign is the radicand.
fn has_degree(item: &Item<'_, '_>) -> bool {
    !item.superscripts.is_empty() && extent(&item.superscripts).0 < (item.x0 + item.x1) / 2.0
}

fn write_scripts(tex: &mut Tex, subscript: &str, superscript: &str) {
    if !subscript.is_empty() {
        tex.raw(&format!("_{{{subscript}}}"));
    }
    if superscript.is_empty() {
        return;
    }
    if superscript.chars().all(|c| c == '\'') {
        tex.raw(superscript);
    } else {
        tex.raw(&format!("^{{{superscript}}}"));
    }
}
