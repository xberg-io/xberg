//! Match one missing space between otherwise identical upright words.
//!
//! The ordinary glyph matcher remains responsible for all other cases. A candidate here must
//! have exactly the same glyph sequence, one additional word boundary, and a measured positive
//! gap at that boundary. Each glyph and each word may participate in only one match.

use std::collections::{HashMap, HashSet};

use super::{SAME_PLACE_SHARE, baseline_reach, upright_span};
use crate::geometry::Rect;
use crate::layout::TextSpan;

const MAX_WORD_GLYPHS: usize = 128;
const MAX_KEY_OCCURRENCES: usize = 32;
// Bound the additional indexing work. The ordinary glyph matcher still runs on larger pages.
const MAX_SPANS: usize = 8_192;
const MAX_GLYPHS: usize = 100_000;
const MAX_WORDS: usize = 12_000;

fn eligible(span: &TextSpan) -> bool {
    span.font_size.is_finite() && span.font_size > 0.0 && span.bbox.height > 0.0 && upright_span(span)
}

fn within_budget(shown: &[TextSpan], held: &[TextSpan]) -> bool {
    if shown.len().saturating_add(held.len()) > MAX_SPANS {
        return false;
    }
    let mut glyphs = 0usize;
    let mut words = 0usize;
    for span in shown.iter().chain(held) {
        // Count before calling to_chars or constructing the indexes.
        let mut in_word = false;
        for ch in span.text.chars() {
            glyphs += 1;
            if glyphs > MAX_GLYPHS {
                return false;
            }
            if ch.is_whitespace() {
                in_word = false;
            } else if !in_word {
                words += 1;
                if words > MAX_WORDS {
                    return false;
                }
                in_word = true;
            }
        }
    }
    true
}

#[derive(Clone, Copy)]
struct Glyph {
    ch: char,
    bbox: Rect,
}

struct Word {
    glyphs: Vec<Glyph>,
    span: usize,
    start: usize,
    end: usize,
    span_len: usize,
}

fn words(spans: &[TextSpan]) -> Vec<Word> {
    let mut result = Vec::new();
    for (span_index, span) in spans.iter().enumerate() {
        if !eligible(span) {
            continue;
        }
        let chars = span.to_chars();
        let mut start = None;
        for i in 0..=chars.len() {
            let inside = chars.get(i).is_some_and(|c| !c.char.is_whitespace());
            match (start, inside) {
                (None, true) => start = Some(i),
                (Some(from), false) => {
                    if i - from <= MAX_WORD_GLYPHS {
                        result.push(Word {
                            glyphs: chars[from..i]
                                .iter()
                                .map(|c| Glyph {
                                    ch: c.char,
                                    bbox: c.bbox,
                                })
                                .collect(),
                            span: span_index,
                            start: from,
                            end: i,
                            span_len: chars.len(),
                        });
                    }
                    // An omitted long word must not make its neighbors adjacent.
                    start = None;
                }
                _ => {}
            }
        }
    }
    result
}

fn valid_glyph(g: Glyph) -> bool {
    g.bbox.x.is_finite()
        && g.bbox.y.is_finite()
        && g.bbox.width.is_finite()
        && g.bbox.height.is_finite()
        && g.bbox.width > 0.0
        && g.bbox.height > 0.0
}

// A pair must be consecutive in the original spans as well as physically on one line.
fn adjacent(a: &Word, b: &Word) -> bool {
    let consecutive = if a.span == b.span {
        a.end.checked_add(1) == Some(b.start)
    } else {
        a.span.checked_add(1) == Some(b.span) && (a.span_len - a.end) + b.start <= 1
    };
    if !consecutive || a.glyphs.len() + b.glyphs.len() > MAX_WORD_GLYPHS {
        return false;
    }
    let left = *a.glyphs.last().unwrap();
    let right = b.glyphs[0];
    if !valid_glyph(left) || !valid_glyph(right) {
        return false;
    }
    let height = left.bbox.height.min(right.bbox.height);
    let gap = right.bbox.x - (left.bbox.x + left.bbox.width);
    (left.bbox.y - right.bbox.y).abs() <= baseline_reach(height) && gap >= -height * 0.15 && gap <= height * 0.8
}

fn key(glyphs: impl Iterator<Item = Glyph>) -> String {
    glyphs.map(|g| g.ch).collect()
}

// The split rendering can insert a measured gap at exactly one boundary. Subtract that
// displacement only after the boundary. Compare glyphs by position in the sequence, including
// repeated narrow letters, so one drawing cannot satisfy two letters.
fn aligned(joined: &[Glyph], first: &[Glyph], second: &[Glyph]) -> bool {
    if first.is_empty() || second.is_empty() || joined.len() != first.len() + second.len() {
        return false;
    }
    let split: Vec<_> = first.iter().chain(second).copied().collect();
    if !joined.iter().copied().all(valid_glyph) || !split.iter().copied().all(valid_glyph) {
        return false;
    }
    let boundary = first.len();
    let gap =
        (split[boundary].bbox.x - split[boundary - 1].bbox.x) - (joined[boundary].bbox.x - joined[boundary - 1].bbox.x);
    let height = joined[boundary].bbox.height.min(split[boundary].bbox.height);
    if !gap.is_finite() || gap <= 0.1 || gap > height * 0.8 {
        return false;
    }
    let increasing = |glyphs: &[Glyph]| glyphs.windows(2).all(|p| p[0].bbox.x < p[1].bbox.x);
    if !increasing(joined) || !increasing(&split) {
        return false;
    }
    joined.iter().zip(&split).enumerate().all(|(i, (a, b))| {
        let reach = (a.bbox.height * SAME_PLACE_SHARE)
            .max(1.0)
            .max(a.bbox.width.min(b.bbox.width) * 0.5);
        let shift = if i >= boundary { gap } else { 0.0 };
        a.ch == b.ch
            && (a.bbox.x - (b.bbox.x - shift)).abs() <= reach
            && (a.bbox.y - b.bbox.y).abs() <= baseline_reach(a.bbox.height.min(b.bbox.height))
    })
}

#[derive(Default)]
struct Index {
    singles: HashMap<String, Vec<usize>>,
    pairs: HashMap<String, Vec<usize>>,
}

impl Index {
    fn new(words: &[Word]) -> Self {
        let mut index = Self::default();
        for (i, word) in words.iter().enumerate() {
            index
                .singles
                .entry(key(word.glyphs.iter().copied()))
                .or_default()
                .push(i);
            if let Some(next) = words.get(i + 1).filter(|next| adjacent(word, next)) {
                let key = key(word.glyphs.iter().chain(&next.glyphs).copied());
                index.pairs.entry(key).or_default().push(i);
            }
        }
        index
    }

    fn bounded(&self, key: &str) -> bool {
        [self.singles.get(key), self.pairs.get(key)]
            .into_iter()
            .flatten()
            .all(|indices| indices.len() <= MAX_KEY_OCCURRENCES)
    }
}

/// Return word starts in the shown read that match a uniquely placed held rendering.
pub(super) fn held_words(shown: &[TextSpan], held: &[TextSpan]) -> HashSet<(usize, usize)> {
    if !within_budget(shown, held) {
        return HashSet::new();
    }
    let shown = words(shown);
    let held = words(held);
    let shown_index = Index::new(&shown);
    let held_index = Index::new(&held);
    // (shown start, shown word count, held start, held word count)
    let mut matches = Vec::new();
    for (key, starts) in &shown_index.singles {
        if !shown_index.bounded(key) || !held_index.bounded(key) {
            continue;
        }
        if let Some(pairs) = held_index.pairs.get(key) {
            for &s in starts {
                for &h in pairs {
                    if aligned(&shown[s].glyphs, &held[h].glyphs, &held[h + 1].glyphs) {
                        matches.push((s, 1, h, 2));
                    }
                }
            }
        }
    }
    for (key, starts) in &shown_index.pairs {
        if !shown_index.bounded(key) || !held_index.bounded(key) {
            continue;
        }
        if let Some(singles) = held_index.singles.get(key) {
            for &s in starts {
                for &h in singles {
                    if aligned(&held[h].glyphs, &shown[s].glyphs, &shown[s + 1].glyphs) {
                        matches.push((s, 2, h, 1));
                    }
                }
            }
        }
    }
    let mut shown_claims = vec![0usize; shown.len()];
    let mut held_claims = vec![0usize; held.len()];
    for &(s, sc, h, hc) in &matches {
        for count in &mut shown_claims[s..s + sc] {
            *count += 1;
        }
        for count in &mut held_claims[h..h + hc] {
            *count += 1;
        }
    }
    let mut result = HashSet::new();
    for (s, sc, h, hc) in matches {
        if shown_claims[s..s + sc].iter().all(|&n| n == 1) && held_claims[h..h + hc].iter().all(|&n| n == 1) {
            for word in &shown[s..s + sc] {
                result.insert((word.span, word.start));
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str, x: f32, y: f32) -> TextSpan {
        let widths: Vec<f32> = text
            .chars()
            .map(|c| match c {
                'i' => 1.0,
                'l' => 2.0,
                ' ' => 3.0,
                _ => 4.0,
            })
            .collect();
        TextSpan {
            text: text.to_owned(),
            bbox: Rect::new(x, y, widths.iter().sum(), 10.0),
            font_size: 10.0,
            char_widths: widths,
            ..TextSpan::default()
        }
    }

    #[test]
    fn one_measured_space_matches_each_narrow_glyph_in_order() {
        let joined = span("lighthouseillicit", 10.0, 20.0);
        let split = span("lighthouse illicit", 10.0, 20.0);
        assert_eq!(
            held_words(std::slice::from_ref(&joined), std::slice::from_ref(&split)),
            HashSet::from([(0, 0)])
        );
        assert_eq!(held_words(&[split], &[joined]), HashSet::from([(0, 0), (0, 11)]));
    }

    #[test]
    fn different_words_multiple_spaces_and_non_upright_are_not_matched() {
        let joined = span("lighthouseillicit", 10.0, 20.0);
        let mut rotated = span("lighthouse illicit", 10.0, 20.0);
        rotated.rotation_degrees = 90.0;
        for split in [
            span("lighthouse illicat", 10.0, 20.0),
            span("light house illicit", 10.0, 20.0),
            span("lighthouse  illicit", 10.0, 20.0),
            span("lighthouse illicit", 10.0, 40.0),
            rotated,
        ] {
            assert!(held_words(std::slice::from_ref(&joined), &[split]).is_empty());
        }
    }

    #[test]
    fn oversized_pages_abstain_without_changing_the_ordinary_matcher() {
        let joined = span("lighthouseillicit", 10.0, 20.0);
        let split = span("lighthouse illicit", 10.0, 20.0);
        let oversized = span(&"a".repeat(MAX_GLYPHS + 1), 0.0, 0.0);
        assert!(held_words(&[joined, oversized], &[split]).is_empty());
    }

    #[test]
    fn ambiguous_held_occurrences_do_not_claim_shown_words() {
        let joined = span("lighthouseillicit", 10.0, 20.0);
        let split = span("lighthouse illicit", 10.0, 20.0);
        assert!(held_words(&[joined], &[split.clone(), split]).is_empty());
    }

    #[test]
    fn adjacent_spans_can_supply_one_boundary_but_not_a_column_gap() {
        let first = span("lighthouse", 10.0, 20.0);
        let second_x = first.bbox.x + first.bbox.width + 3.0;
        let second = span("illicit", second_x, 20.0);
        let joined = span("lighthouseillicit", 10.0, 20.0);
        assert_eq!(
            held_words(std::slice::from_ref(&joined), &[first.clone(), second]),
            HashSet::from([(0, 0)])
        );
        let distant = span("illicit", second_x + 40.0, 20.0);
        assert!(held_words(&[joined], &[first, distant]).is_empty());
    }
}
