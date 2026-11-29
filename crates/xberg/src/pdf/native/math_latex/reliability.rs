//! Whether rebuilt TeX is fit to publish in place of the plain reading of its source spans.

use super::{CLUSTER_GAP_EM, Class, Formula, Piece, ROW_TOLERANCE_EM, SCRIPT_SIZE_RATIO};

/// Whether rebuilt TeX is well formed enough to publish. Wrong math is worse than the plain prose
/// reading, so a formula the layout pass could not structure is left as its source spans: an
/// empty group that scripts nothing (`{}` outside `{}^{14}C`), a script after an operator
/// (`=_{2}`, a leading `^{`) or unbalanced braces mark a base or fraction part that landed in the
/// wrong place.
pub(super) fn tex_is_reliable(tex: &str) -> bool {
    if tex
        .match_indices("{}")
        .any(|(at, group)| !tex[at + group.len()..].starts_with(['^', '_']))
    {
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

/// Whether `formula` keeps every glyph of its rows that belongs with it: no prose word set
/// between its leftmost and rightmost glyph on its axis (`x=\xi` and `\phi'(\xi)=0` read as one
/// formula across `if`), and no script-size math glyph touching a script-size member on its row
/// as the next glyph of that script or fraction part (the `c` of a numerator `29c` left on a
/// line of its own). Either means the rebuild spliced across or dropped part of the source, so
/// its TeX would misstate it. An accent drawn as its own glyph (`¯` over `D`) is not counted. A
/// formula that already hangs a script on no base (`{}_{3}`) is not judged here: its source
/// text would scatter the same pieces over several lines.
pub(super) fn holds_every_glyph_inside(formula: &Formula<'_>, pieces: &[Piece<'_>]) -> bool {
    if formula.tex.contains("{}") {
        return true;
    }
    let tolerance = formula.size * ROW_TOLERANCE_EM;
    let script = formula.size * SCRIPT_SIZE_RATIO;
    !pieces.iter().any(|piece| {
        if piece.is_blank()
            || piece.accent().is_some()
            || formula.members.iter().any(|member| member.span == piece.span)
        {
            return false;
        }
        let centre = (piece.x0 + piece.x1) / 2.0;
        let row: Vec<&Piece<'_>> = formula
            .members
            .iter()
            .filter(|member| (member.base - piece.base).abs() <= tolerance)
            .collect();
        let inside = piece.class == Class::Prose
            && (piece.base - formula.base).abs() <= tolerance
            && centre > formula.x0
            && centre < formula.x1;
        let continues_a_part = piece.is_math()
            && piece.size <= script
            && row
                .iter()
                .any(|member| member.size <= script && piece.gap(member) <= formula.size * CLUSTER_GAP_EM);
        !row.is_empty() && (inside || continues_a_part)
    })
}
