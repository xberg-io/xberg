//! Spelling a formula's pieces as LaTeX from their layout: the axis row, scripts hung on
//! their bases, numerators over denominators, limits, accents and radicals.

use super::glyphs::{MathFont, spell_glyph};
use super::{
    ACCENT_SHARE, AXIS_OVERLAP_EM, BASE_REACH_EM, CLUSTER_GAP_EM, COLLISION_SHARE, FRACTION_LEFT_GAP_EM,
    FRACTION_OFFSET_EM, LIMIT_OFFSET_EM, LIMIT_SHARE, MAX_DEPTH, OFF_AXIS_EM, Piece, SAME_ROW_EM, SCRIPT_REACH_EM,
    SCRIPT_SIZE_RATIO, STACK_SHARE, STRUCTURE_OFFSET_EM, axis_row, contains, glyphs, is_label_line, is_problem_label,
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
    match arrange(pieces, depth) {
        Arranged::Tex(tex) => Some(tex),
        Arranged::Collided | Arranged::Unspellable => None,
        Arranged::Items(items, size, _) => write_items(&items, depth, size),
    }
}

/// A group laid out as items, or the TeX it reduces to without a layout.
enum Arranged<'p, 'a> {
    Tex(String),
    Collided,
    /// A cluster that is no script of the group's bases is a problem label: the group cannot be
    /// spelled without inventing a base for it.
    Unspellable,
    /// The items, the group's size and its glyphs.
    Items(Vec<Item<'p, 'a>>, f32, Vec<&'p Piece<'a>>),
}

fn arrange<'p, 'a>(pieces: &[&'p Piece<'a>], depth: usize) -> Arranged<'p, 'a> {
    let visible: Vec<&'p Piece<'a>> = pieces.iter().copied().filter(|piece| !piece.is_blank()).collect();
    if visible.is_empty() {
        return Arranged::Tex(String::new());
    }
    if depth >= MAX_DEPTH {
        return Arranged::Tex(flat_tex(&visible));
    }
    let size = visible.iter().map(|piece| piece.size).fold(0.0_f32, f32::max);
    let (accents, glyphs) = split_accents(&visible, size);
    let Some(axis) = axis_row(&glyphs) else {
        return Arranged::Tex(flat_tex(&visible));
    };
    if axis_glyphs_collide(&axis) {
        return Arranged::Collided;
    }
    let base = axis[0].base;
    let rest: Vec<&'p Piece<'a>> = glyphs.iter().copied().filter(|piece| !contains(&axis, piece)).collect();
    let on_axis = |piece: &Piece<'_>| {
        (piece.base - base).abs() <= size * OFF_AXIS_EM
            || (piece.radical && covers_axis_radicand(piece, &axis, &glyphs, size))
    };
    let mut items: Vec<Item<'p, 'a>> = axis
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
    let above = clusters(
        rest.iter()
            .copied()
            .filter(|piece| !on_axis(piece) && piece.base > base + size * OFF_AXIS_EM),
        &axis,
        size,
    );
    let below = clusters(
        rest.iter()
            .copied()
            .filter(|piece| !on_axis(piece) && piece.base < base - size * OFF_AXIS_EM),
        &axis,
        size,
    );
    let (above, below) = pair_stacks(&mut items, above, below, &axis, base, size);
    if !attach_scripts(&mut items, above, below, size) {
        return Arranged::Unspellable;
    }
    Arranged::Items(items, size, glyphs)
}

/// The rows a formula without a relation writes as scripts of nothing, to be read apart from it:
/// each a group of source spans. Table V of arXiv 2312.13591 p. 8 wrote the value
/// `3356.0⁺³·⁷₋₇.₆` beside the next cell's `Ξ_c K* [3361.1]` as `{}^{3356.0_{-7.6}^{+3.7}}`, and
/// the next row's dash as `{}_{-}`. Such a script holds a full-size glyph; an extension-font
/// glyph (an integral or sum set off the axis) stays a script, as do an exercise or equation
/// label (`(16)`, `14.`) and punctuation, beside a formula that is otherwise read right
/// (`5x^{2}+8x-12` of Gutenberg 33283 p. 139). The script-size marks hanging on a stray row
/// (the value's `V`) go with it.
fn stray_rows(pieces: &[&Piece<'_>]) -> Vec<Vec<usize>> {
    let Arranged::Items(items, size, members) = arrange(pieces, 0) else {
        return Vec::new();
    };
    let related = members
        .iter()
        .any(|piece| piece.accent().is_none() && piece.text.chars().any(glyphs::is_relation));
    if related {
        return Vec::new();
    }
    let scripts = |item: &Item<'_, '_>| -> Vec<usize> {
        item.subscripts
            .iter()
            .chain(&item.superscripts)
            .map(|piece| piece.span)
            .collect()
    };
    let stray = |item: &Item<'_, '_>| {
        item.subscripts.iter().chain(&item.superscripts).any(|piece| {
            !piece.extension
                && !piece.is_blank()
                && piece.size >= size * SCRIPT_SIZE_RATIO
                && piece
                    .text
                    .chars()
                    .any(|c| c.is_alphanumeric() || glyphs::is_operator(c))
                && !is_problem_label(piece.text)
        })
    };
    let mut groups: Vec<(f32, Vec<usize>)> = Vec::new();
    let mut marks = Vec::new();
    for item in &items {
        if !matches!(item.kind, ItemKind::Orphan) {
            continue;
        }
        if stray(item) {
            groups.push((item.x1, scripts(item)));
        } else {
            marks.push(item);
        }
    }
    for item in marks {
        let reach = |x1: f32| item.x0 >= x1 - size * BASE_REACH_EM && item.x0 - x1 <= size * SCRIPT_REACH_EM;
        if let Some((_, group)) = groups.iter_mut().find(|(x1, _)| reach(*x1)) {
            group.extend(scripts(item));
        }
    }
    groups.into_iter().map(|(_, group)| group).collect()
}

/// `unit` split into its [`stray_rows`] and the rest, each to be read on its own, or `unit`
/// itself when it has none or is nothing else.
pub(super) fn split_stray_rows<'p, 'a>(
    unit: Vec<&'p Piece<'a>>,
) -> Result<Vec<Vec<&'p Piece<'a>>>, Vec<&'p Piece<'a>>> {
    let strays = stray_rows(&unit);
    let stray_spans: std::collections::HashSet<usize> = strays.iter().flatten().copied().collect();
    if strays.is_empty() || unit.iter().all(|piece| stray_spans.contains(&piece.span)) {
        return Err(unit);
    }
    let mut parts: Vec<Vec<&'p Piece<'a>>> = strays
        .iter()
        .map(|stray| {
            unit.iter()
                .copied()
                .filter(|piece| stray.contains(&piece.span))
                .collect()
        })
        .collect();
    parts.push(
        unit.into_iter()
            .filter(|piece| !stray_spans.contains(&piece.span))
            .collect(),
    );
    Ok(parts)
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
///
/// A run that opens with a script of an axis glyph takes no full-size glyph set off its
/// baseline: in `(−1)ⁿ xⁿ/n!` the numerator starts right after the exponent of `)`, and read
/// as one run the two wrote `(-1)^{{}_{n}x}` and lost the fraction. A sum's limits open their
/// numerator's run (`∑_{n=0} a_n cos(nω)`) and keep it.
fn clusters<'p, 'a>(
    pieces: impl Iterator<Item = &'p Piece<'a>>,
    axis: &[&Piece<'_>],
    size: f32,
) -> Vec<Vec<&'p Piece<'a>>>
where
    'a: 'p,
{
    let mut sorted: Vec<&'p Piece<'a>> = pieces.collect();
    sorted.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    let full_size = |piece: &Piece<'_>| piece.size >= size * SCRIPT_SIZE_RATIO;
    let scripts_axis = |script: &Piece<'_>| {
        axis.iter()
            .any(|glyph| script.x0 >= glyph.x1 - size * BASE_REACH_EM && script.x0 - glyph.x1 <= size * SCRIPT_REACH_EM)
    };
    let leaves_scripts = |cluster: &[&Piece<'_>], piece: &Piece<'_>| {
        scripts_axis(cluster[0])
            && full_size(piece)
            && !cluster.iter().any(|&member| full_size(member))
            && (piece.base - cluster[0].base).abs() > size * STRUCTURE_OFFSET_EM
    };
    let mut clusters: Vec<Vec<&'p Piece<'a>>> = Vec::new();
    for piece in sorted {
        match clusters.last_mut() {
            Some(cluster)
                if piece.x0 - extent(cluster).1 <= size * CLUSTER_GAP_EM
                    && (piece.base - cluster[0].base).abs() <= size * SAME_ROW_EM
                    && !leaves_scripts(cluster.as_slice(), piece) =>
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
    if highest > base - size * FRACTION_OFFSET_EM || is_lone_operator(upper) || is_lone_operator(lower) {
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

/// A run of nothing but binary operators: no fraction part. Under a table value it is the
/// next row's dash for an empty cell, which arXiv 2312.13591 p. 8 wrote as `\frac{3356.0}{-}`.
fn is_lone_operator(part: &[&Piece<'_>]) -> bool {
    part.iter()
        .all(|piece| piece.text.chars().all(|c| c.is_whitespace() || glyphs::is_operator(c)))
}

/// Hang each unpaired cluster on the item it scripts; a cluster with no base in reach gets an
/// [`ItemKind::Orphan`] base at its own position.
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

/// Write each item with its scripts. Two numbers a wide gap apart on one row are two
/// quantities, not one: `1` and `3a²`, numerators of two fractions, wrote `13a^{2}`; a thin
/// space keeps them apart.
fn write_items(items: &[Item<'_, '_>], depth: usize, size: f32) -> Option<String> {
    let mut tex = Tex::default();
    // Radical signs whose argument is still to come: each takes the item after it, the
    // innermost last, so the braces of all of them close after that item.
    let mut pending = 0_usize;
    let mut previous_x1 = f32::NEG_INFINITY;
    for (index, item) in items.iter().enumerate() {
        let apart = item.x0 - previous_x1 > size * CLUSTER_GAP_EM;
        previous_x1 = item.x1;
        let subscript = group_tex(&item.subscripts, depth + 1)?;
        let superscript = group_tex(&item.superscripts, depth + 1)?;
        if !radical_context_is_readable(items, index) {
            return None;
        }
        // `Some(command)` for a radical sign still awaiting its argument.
        let mut radical_sign = None;
        let mut body = Tex::default();
        match &item.kind {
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
                    radical_sign = Some(format!("{spelled}[{superscript}]"));
                } else if radical && !(subscript.is_empty() && superscript.is_empty()) {
                    body.raw(&format!("{spelled}{{{subscript}{superscript}}}"));
                } else if radical {
                    radical_sign = Some(spelled);
                } else {
                    if apart
                        && tex.out.ends_with(|c: char| c.is_ascii_digit())
                        && spelled.starts_with(|c: char| c.is_ascii_digit())
                    {
                        tex.raw("\\;");
                    }
                    body.push(&spelled, command && item.accents.is_empty());
                    write_scripts(&mut body, &subscript, &superscript);
                }
            }
            ItemKind::Fraction(upper, lower) => {
                let (numerator, denominator) = (group_tex(upper, depth + 1)?, group_tex(lower, depth + 1)?);
                body.raw(&format!("\\frac{{{numerator}}}{{{denominator}}}"));
                write_scripts(&mut body, &subscript, &superscript);
            }
            ItemKind::Limits(upper, lower) => {
                let (upper, lower) = (group_tex(upper, depth + 1)?, group_tex(lower, depth + 1)?);
                body.raw(&format!("{{}}_{{{lower}}}^{{{upper}}}"));
                write_scripts(&mut body, &subscript, &superscript);
            }
            ItemKind::Orphan => {
                body.raw("{}");
                write_scripts(&mut body, &subscript, &superscript);
            }
        }
        if let Some(sign) = radical_sign {
            if pending > 0 {
                tex.raw("{");
            }
            tex.push(&sign, false);
            pending += 1;
        } else if pending > 0 {
            tex.raw(&format!("{{{}}}{}", body.out, "}".repeat(pending - 1)));
            pending = 0;
        } else {
            let command = body.after_command;
            tex.push(&body.out, command);
        }
    }
    if pending > 0 {
        tex.raw(&format!("{{}}{}", "}".repeat(pending - 1)));
    }
    Some(tex.out)
}

/// Whether the extension-font radical sign at `items[index]` can be read, its radicand being
/// the item after it. A tall sign covers a fraction, over anything else the radicand is a guess.
/// A small sign is read only where the radicand ends the formula or a relation, punctuation or
/// a closing delimiter follows it: `\sqrt{x^2+y^2}` arrives as x, 2, +, y, 2, and the radicand
/// is not drawn.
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
