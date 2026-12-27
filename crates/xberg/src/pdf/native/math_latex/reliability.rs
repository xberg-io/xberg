//! Whether rebuilt TeX is fit to publish in place of the plain reading of its source spans.

use std::collections::HashSet;

use super::glyphs::{is_operator, is_relation};
use super::index::{Neighbours, PROBE_SLACK};
use super::{CLUSTER_GAP_EM, Class, Formula, Piece, ROW_TOLERANCE_EM, SAME_ROW_EM, SCRIPT_SIZE_RATIO, WORD_GAP_EM};

/// Whether rebuilt TeX is well formed enough to publish. Wrong math is worse than the plain prose
/// reading, so a formula the layout pass could not structure is left as its source spans: an
/// empty group that scripts nothing (`{}` outside `{}^{14}C`), a script after an operator
/// (`=_{2}`, a leading `^{`) or unbalanced braces mark a base or fraction part that landed in the
/// wrong place.
pub(super) fn tex_is_reliable(tex: &str) -> bool {
    // Lone points or digits hung one after another on no base (`{}_{.}{}_{7}`) are the pieces of
    // a number on another row.
    if fragments_a_number(tex) {
        return false;
    }
    if tex
        .match_indices("{}")
        .any(|(at, group)| !tex[at + group.len()..].starts_with(['^', '_']))
    {
        return false;
    }
    let scripts = script_groups(tex);
    // A script that is no exponent or index: punctuation, an operator or a list label printed
    // beside a formula and hung on it by position (`{}_{9.}`, `{}^{(16)}`).
    if scripts.iter().any(is_stray_script) {
        return false;
    }
    // Base-less scripts one after another are the pieces of a number or of a label line on
    // another row (`{}_{4}{}_{.}{}_{.}{}_{1}`): no glyph of the formula carries them.
    if chains_fragments(tex, &scripts) {
        return false;
    }
    let mut depth = 0i32;
    let mut previous: Option<char> = None;
    for ch in tex.chars() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            '^' | '_' if previous.is_none_or(|before| matches!(before, '=' | '+' | '-' | ',' | ';' | '(' | '[')) => {
                return false;
            }
            _ => {}
        }
        previous = Some(ch);
    }
    depth == 0
}

/// `tex` as it is published, or `None` when it is not reliable. Fragment chains are judged
/// before [`without_punctuation_scripts`] writes the punctuation between their links back as
/// punctuation: `{}_{4}{}_{.}{}_{.}{}_{1}` is a chain of column pieces, but rewritten it reads
/// `{}_{4}..{}_{1}`, where nothing links the two remaining scripts. An isolated trailing
/// punctuation script (`...]_{.}`) is not a chain and is still written as punctuation.
pub(super) fn publishable_tex(tex: &str) -> Option<String> {
    if chains_fragments_a_number(tex) {
        return None;
    }
    let tex = without_punctuation_scripts(tex);
    tex_is_reliable(&tex).then_some(tex)
}

/// Whether `tex` hangs fragment scripts on no base, alone ([`fragments_a_number`]) or in a
/// chain of two or more ([`chains_fragments`]).
fn chains_fragments_a_number(tex: &str) -> bool {
    fragments_a_number(tex) || chains_fragments(tex, &script_groups(tex))
}

/// Whether `formula` keeps every glyph of its rows that belongs with it: no text-font digit
/// going on with, or going before, a script-size number of its row (the `.3` of an exponent `+0.3` read as
/// `^{+0}`), no script-size math glyph touching a script-size member on its row as the next
/// glyph of that script or fraction part (the `c` of a numerator `29c` left on a line of its
/// own), and no prose word set between its leftmost and rightmost glyph on its axis (`x=\xi`
/// and `\phi'(\xi)=0` read as one formula across `if`), and no text-font script of a member left
/// out ([`drops_a_text_script`]). Each means the rebuild spliced across or
/// dropped part of the source, so its TeX would misstate it. An accent drawn as its own glyph
/// (`¯` over `D`) is not counted. Only the number test judges a formula that already hangs a
/// script on no base (`{}_{3}`): its other pieces are scattered either way, and its source
/// text would scatter them further.
pub(super) fn holds_every_glyph_among(formula: &Formula<'_>, pieces: &Neighbours<'_, '_>) -> bool {
    let tolerance = formula.size * ROW_TOLERANCE_EM;
    let script = formula.size * SCRIPT_SIZE_RATIO;
    let judges_glyphs = !formula.tex.contains("{}");
    let (low, high) = formula
        .members
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), member| {
            (low.min(member.base), high.max(member.base))
        });
    let members: HashSet<usize> = formula.members.iter().map(|member| member.span).collect();
    let rows = formula.size * SAME_ROW_EM;
    let window = (
        (low - tolerance).min(formula.base - rows),
        (high + tolerance).max(formula.base + rows),
    );
    // Only a glyph inside the formula's extent, or touching a member, can count against it.
    let reach = formula.size * CLUSTER_GAP_EM + PROBE_SLACK;
    !pieces.any(window, (formula.x0 - reach, formula.x1 + reach), |piece| {
        if piece.is_blank() || piece.accent().is_some() || members.contains(&piece.span) {
            return false;
        }
        let centre = (piece.x0 + piece.x1) / 2.0;
        if drops_a_text_script(formula, piece, centre) {
            return true;
        }
        if piece.base < low - tolerance || piece.base > high + tolerance {
            return false;
        }
        let row: Vec<&Piece<'_>> = formula
            .members
            .iter()
            .filter(|member| (member.base - piece.base).abs() <= tolerance)
            .collect();
        let inside = judges_glyphs
            && piece.class == Class::Prose
            && (piece.base - formula.base).abs() <= tolerance
            && centre > formula.x0
            && centre < formula.x1;
        let continues_a_part = piece.class != Class::Prose
            && piece.size <= script
            && row.iter().any(|member| {
                member.size <= script
                    && piece.gap(member) <= formula.size * CLUSTER_GAP_EM
                    && ((judges_glyphs && piece.is_math())
                        || (piece.x0 >= member.x0 && continues_number(member.text, piece.text))
                        || (piece.x1 <= member.x1 && continues_number(piece.text, member.text)))
            });
        !row.is_empty() && (inside || continues_a_part)
    })
}

/// [`holds_every_glyph_among`] over unindexed pieces.
#[cfg(test)]
pub(super) fn holds_every_glyph_inside(formula: &Formula<'_>, pieces: &[Piece<'_>]) -> bool {
    holds_every_glyph_among(formula, &Neighbours::new(pieces.iter().collect()))
}

/// Whether `piece` is a script-size text-font glyph raised or lowered off `formula`'s axis inside
/// its extent, against one of its members: a script of that member the rebuild could not take
/// (the `þ` that a text font draws as the `+` of `R_+^{n_x}`). The TeX would print the formula
/// without it and leave the glyph to land elsewhere in the prose.
fn drops_a_text_script(formula: &Formula<'_>, piece: &Piece<'_>, centre: f32) -> bool {
    let rise = (piece.base - formula.base).abs();
    piece.class == Class::Prose
        && !formula.tex.contains("{}")
        && piece.size <= formula.size * SCRIPT_SIZE_RATIO
        && rise > formula.size * ROW_TOLERANCE_EM
        && rise <= formula.size * SAME_ROW_EM
        && centre > formula.x0
        && centre < formula.x1
        && formula
            .members
            .iter()
            .any(|member| piece.gap(member) <= formula.size * CLUSTER_GAP_EM)
}

/// Whether text-font `next` goes on with the number `member` ends with (`+0` then `.3`, or
/// the point of `.3` drawn as a glyph of its own).
fn continues_number(member: &str, next: &str) -> bool {
    let next = next.trim_start();
    member.trim_end().ends_with(|c: char| c.is_ascii_digit())
        && (next.starts_with(|c: char| c.is_ascii_digit())
            || next
                .strip_prefix(['.', ','])
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_digit())))
}

/// Whether two glyphs on `formula`'s axis stand apart with nothing between them: a gap wider
/// than TeX sets between two glyphs or two array columns, that no other member spans, with no
/// operator, relation or punctuation on either side. Two numerators of separate fractions on
/// one row (`1` and `3a^2`) read as one formula `13a^{2}` that way.
pub(super) fn juxtaposes_apart_glyphs(formula: &Formula<'_>) -> bool {
    let tolerance = formula.size * ROW_TOLERANCE_EM;
    let script = formula.size * SCRIPT_SIZE_RATIO;
    let mut axis: Vec<&Piece<'_>> = formula
        .members
        .iter()
        .filter(|member| member.size > script && (member.base - formula.base).abs() <= tolerance)
        .collect();
    axis.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    let joins =
        |c: char| is_operator(c) || is_relation(c) || matches!(c, ',' | ';' | '.' | ':' | '(' | ')' | '[' | ']');
    axis.windows(2).any(|pair| {
        let (left, right) = (pair[0], pair[1]);
        let (from, to) = (left.x1, right.x0);
        to - from > formula.size * WORD_GAP_EM
            && !formula.members.iter().any(|member| {
                member.x0 < to && member.x1 > from && !std::ptr::eq(member, left) && !std::ptr::eq(member, right)
            })
            && !left.text.trim_end().chars().next_back().is_some_and(joins)
            && !right.text.trim_start().chars().next().is_some_and(joins)
    })
}

/// Whether `tex` hangs two lone points or digits on no base one right after the other.
fn fragments_a_number(tex: &str) -> bool {
    tex.match_indices("{}").any(|(at, _)| {
        let rest = &tex[at + 2..];
        rest.strip_prefix(['_', '^'])
            .and_then(after_lone_group)
            .and_then(|after| after.strip_prefix("{}"))
            .and_then(|after| after.strip_prefix(['_', '^']))
            .and_then(after_lone_group)
            .is_some()
    })
}

/// The text after a leading group holding one point or digit (`{.}`, `{7}`).
fn after_lone_group(body: &str) -> Option<&str> {
    let mut chars = body.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some('{'), Some(c), Some('}')) if c == '.' || c.is_ascii_digit() => Some(&body[3..]),
        _ => None,
    }
}

/// One `_{...}` or `^{...}` group of `tex`: its content, where its `_`/`^` stands, where it ends,
/// and whether it hangs on an empty base `{}` or on nothing, so that no glyph of the formula
/// carries it.
struct Script<'a> {
    content: &'a str,
    base_less: bool,
    at: usize,
    /// Byte offset just past the group's closing brace.
    end: usize,
}

/// Every `_{...}` and `^{...}` group of `tex`, nested groups included.
fn script_groups(tex: &str) -> Vec<Script<'_>> {
    let mut groups = Vec::new();
    for (at, _) in tex.match_indices(['_', '^']) {
        let rest = &tex[at + 1..];
        if !rest.starts_with('{') {
            continue;
        }
        let mut depth = 0_usize;
        for (offset, ch) in rest.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        groups.push(Script {
                            content: &rest[1..offset],
                            base_less: at == 0 || tex[..at].ends_with("{}"),
                            at,
                            end: at + 1 + offset + 1,
                        });
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    groups
}

/// Whether `script` is only punctuation, or an operator or a list label on no base. Punctuation
/// alone never is a script: `X_{.}` is a sentence's full stop (rewritten by
/// [`without_punctuation_scripts`]). An operator (`\times`, `\pm`) or a label such as `9.` or
/// `(16)` is a stray only on no base, where no glyph carries it: `K^{\times}`, `W^{\pm}` and
/// `f^{(3)}` are exponents of the glyph before them.
fn is_stray_script(script: &Script<'_>) -> bool {
    const OPERATOR_COMMANDS: &[&str] = &["\\times", "\\div", "\\pm", "\\mp", "\\cdot", "="];
    let content = script.content.trim();
    if content.chars().all(|c| matches!(c, '.' | ',' | ';' | ':')) {
        return true;
    }
    script.base_less && (OPERATOR_COMMANDS.contains(&content) || is_list_label(content))
}

/// A printed list or problem label (`9.`, `(16)`): digits with the punctuation of a label.
fn is_list_label(content: &str) -> bool {
    let number = content.trim_start_matches('(').trim_end_matches([')', '.']);
    !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
        && (content.ends_with('.') || content.starts_with('(') || content.ends_with(')'))
}

/// Whether base-less scripts stand one after another with nothing between them and two or more
/// of them are pieces of a number or a label. A prescript that names something with a base-less
/// subscript after it (`{}^{X^{\infty}}{}_{(n-1)!}`) is how TeX sets a left and a right index,
/// and a row of large prescripts (`{}^{-32.1699}{}^{-0.0358}`) is a matrix entry; both keep.
fn chains_fragments(tex: &str, scripts: &[Script<'_>]) -> bool {
    let base_less: Vec<&Script<'_>> = scripts.iter().filter(|script| script.base_less).collect();
    let mut run: Vec<&Script<'_>> = Vec::new();
    for script in base_less {
        if run.last().is_some_and(|last| last.end > script.at) {
            // A script nested in the group before it is part of that group, not a chain link.
            continue;
        }
        let adjacent = run.last().is_some_and(|last| {
            let between = &tex[last.end..script.at];
            between.is_empty() || between == "{}"
        });
        if !adjacent {
            run.clear();
        }
        run.push(script);
        if run.iter().filter(|script| is_fragment(script.content)).count() >= 2 {
            return true;
        }
    }
    false
}

/// A piece of a number or of a label hung on no base: digits with only punctuation around them
/// (`4`, `9.`, `(16)`), or punctuation alone.
fn is_fragment(content: &str) -> bool {
    let content = content.trim();
    let number = content.trim_start_matches('(').trim_end_matches([')', '.']);
    !number.is_empty()
        && number.len() <= 2
        && number.bytes().all(|b| b.is_ascii_digit())
        && content
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | ';' | ':' | '(' | ')'))
}

/// [`without_punctuation_scripts`]: `tex` with each script that is only punctuation written as
/// that punctuation. A sentence's full stop printed after a formula is not its subscript
/// (`...]_{.}` reads `...].`, `x{}_{,}y` reads `x,y`).
pub(super) fn without_punctuation_scripts(tex: &str) -> String {
    let mut out = String::with_capacity(tex.len());
    let mut rest = tex;
    while let Some(at) = rest.find(['_', '^']) {
        let group = &rest[at + 1..];
        let end = group.find('}').filter(|_| group.starts_with('{'));
        match end {
            Some(end) if end > 1 && group[1..end].chars().all(|c| matches!(c, '.' | ',' | ';' | ':')) => {
                let before = rest[..at].strip_suffix("{}").unwrap_or(&rest[..at]);
                out.push_str(before);
                out.push_str(&group[1..end]);
                rest = &group[end + 1..];
            }
            _ => {
                out.push_str(&rest[..=at]);
                rest = group;
            }
        }
    }
    out.push_str(rest);
    out
}
