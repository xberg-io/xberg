//! The turn between the rasters of the two reads.
//!
//! The default read deskews its binarized raster and the unbinarized read cannot, so on a tilted
//! page the second read's boxes are turned against the first read's. A scale and offset per axis
//! cannot express that: words away from the center miss their own place and would be added again.

use super::{
    BoxBounds, MIN_NON_FRAGMENT_WORD_CHARS, PageFrame, TextLine, group_words_into_lines, join_words, median,
    sample_anchors, union_word_bounds,
};
use std::collections::HashMap;

/// Fewest words printed once by each read that can show the second raster is turned.
const MIN_TURN_ANCHORS: usize = 8;
/// Shortest distance between two anchors, in word heights, whose direction measures a turn.
const MIN_TURN_BASELINE: f64 = 5.0;
/// Largest miss, in word heights, at which an anchor agrees with the turn.
const MAX_TURN_MISS: f64 = 0.5;

/// A rotation and shift from the second read's pixels to the default read's.
#[derive(Clone, Copy, Debug)]
struct Turn {
    sin: f64,
    cos: f64,
    shift_x: f64,
    shift_y: f64,
}

impl Turn {
    fn rotate(self, x: f64, y: f64) -> (f64, f64) {
        (self.cos * x - self.sin * y, self.sin * x + self.cos * y)
    }

    /// Move a box to where its center lands. The box keeps its size: it bounds upright glyphs.
    fn map_bounds(self, bounds: BoxBounds) -> BoxBounds {
        let (x, y) = self.rotate(bounds.center_x(), bounds.center_y());
        let dx = x + self.shift_x - bounds.center_x();
        let dy = y + self.shift_y - bounds.center_y();
        BoxBounds {
            left: bounds.left + dx,
            top: bounds.top + dy,
            right: bounds.right + dx,
            bottom: bounds.bottom + dy,
        }
    }
}

/// The boxes of the words that the lines hold exactly once, by word key.
fn words_printed_once(lines: &[TextLine]) -> HashMap<&str, Option<BoxBounds>> {
    let mut boxes = HashMap::new();
    for word in lines.iter().flat_map(|line| &line.words) {
        if word.key.chars().count() >= MIN_NON_FRAGMENT_WORD_CHARS {
            boxes
                .entry(word.key.as_str())
                .and_modify(|bounds| *bounds = None)
                .or_insert(Some(word.bounds));
        }
    }
    boxes
}

/// Where each word that both reads print once stands: `(second read, default read)`.
fn anchors(
    primary: &[TextLine],
    candidate: &[TextLine],
    frames: Option<(PageFrame, PageFrame)>,
) -> Vec<(BoxBounds, BoxBounds)> {
    let primary_words = words_printed_once(primary);
    let candidate_words = words_printed_once(candidate);
    candidate
        .iter()
        .flat_map(|line| &line.words)
        .filter_map(|word| {
            let bounds = (*candidate_words.get(word.key.as_str())?)?;
            let known = (*primary_words.get(word.key.as_str())?)?;
            let bounds = frames.map_or(bounds, |(target, own)| bounds.in_frame(own, target));
            Some((bounds, known))
        })
        .collect()
}

/// The turn that puts the second read's words on the default read's, or `None` when the two
/// rasters are not turned against each other far enough to move a word off its place, or no
/// single turn explains the words that both reads hold.
fn page_turn(primary: &[TextLine], candidate: &[TextLine], frames: Option<(PageFrame, PageFrame)>) -> Option<Turn> {
    let anchors = anchors(primary, candidate, frames);
    if anchors.len() < MIN_TURN_ANCHORS {
        return None;
    }
    let anchors = sample_anchors(&anchors);
    let height = median(&mut anchors.iter().map(|(_, known)| known.height()).collect::<Vec<_>>());
    let mut angles = Vec::new();
    let mut span = 0.0_f64;
    for (index, (word, known)) in anchors.iter().enumerate() {
        for (other_word, other_known) in &anchors[index + 1..] {
            let (x, y) = (
                other_word.center_x() - word.center_x(),
                other_word.center_y() - word.center_y(),
            );
            let (known_x, known_y) = (
                other_known.center_x() - known.center_x(),
                other_known.center_y() - known.center_y(),
            );
            let distance = known_x.hypot(known_y);
            if distance >= height * MIN_TURN_BASELINE {
                span = span.max(distance);
                angles.push((x * known_y - y * known_x).atan2(x * known_x + y * known_y));
            }
        }
    }
    if angles.is_empty() {
        return None;
    }
    let angle = median(&mut angles);
    let miss = height * MAX_TURN_MISS;
    if angle.abs() * span < miss {
        return None;
    }
    let (sin, cos) = angle.sin_cos();
    let mut turn = Turn {
        sin,
        cos,
        shift_x: 0.0,
        shift_y: 0.0,
    };
    let (mut shifts_x, mut shifts_y): (Vec<f64>, Vec<f64>) = anchors
        .iter()
        .map(|(word, known)| {
            let (x, y) = turn.rotate(word.center_x(), word.center_y());
            (known.center_x() - x, known.center_y() - y)
        })
        .unzip();
    turn.shift_x = median(&mut shifts_x);
    turn.shift_y = median(&mut shifts_y);
    let agreeing = anchors
        .iter()
        .filter(|(word, known)| {
            let mapped = turn.map_bounds(*word);
            (mapped.center_x() - known.center_x()).abs() <= miss && (mapped.center_y() - known.center_y()).abs() <= miss
        })
        .count();
    (agreeing * 2 > anchors.len()).then_some(turn)
}

/// The second read's lines in the default read's pixels.
///
/// The boxes of tilted lines reach over the rows beside them, so a line can hold words of two rows. Once
/// its words are turned, such a line is cut into its rows. The row with the most words stays the line, and
/// the words of the others go to the nearest line of their own row.
fn turn_lines(lines: Vec<TextLine>, turn: Turn, frames: Option<(PageFrame, PageFrame)>) -> Vec<TextLine> {
    let place =
        |bounds: BoxBounds| turn.map_bounds(frames.map_or(bounds, |(target, own)| bounds.in_frame(own, target)));
    let mut turned = Vec::with_capacity(lines.len());
    let mut strays = Vec::new();
    for mut line in lines {
        if line.words.is_empty() {
            line.bounds = place(line.bounds);
            turned.push(line);
            continue;
        }
        for word in &mut line.words {
            word.bounds = place(word.bounds);
        }
        let mut rows = group_words_into_lines(std::mem::take(&mut line.words));
        rows.sort_by_key(|row| std::cmp::Reverse(row.words.len()));
        let mut rows = rows.into_iter();
        line.words = rows.next().map(|row| row.words).unwrap_or_default();
        settle(&mut line);
        for mut row in rows {
            row.page_number = line.page_number;
            strays.push((turned.len() + 1, row));
        }
        turned.push(line);
    }
    // From the last one, so that a stray without a row of its own does not move the places of the others.
    for (after, mut stray) in strays.into_iter().rev() {
        match nearest_line_of_row(&turned, &stray) {
            Some(index) => {
                turned[index].words.append(&mut stray.words);
                settle(&mut turned[index]);
            }
            None => {
                settle(&mut stray);
                turned.insert(after, stray);
            }
        }
    }
    turned
}

/// Rebuild a line's box, word order and text from its words.
fn settle(line: &mut TextLine) {
    line.words
        .sort_by(|left, right| left.bounds.left.total_cmp(&right.bounds.left));
    line.bounds = union_word_bounds(&line.words);
    line.original_text = join_words(&line.words);
}

/// The line with words on the stray's row that is closest to it from side to side.
fn nearest_line_of_row(lines: &[TextLine], stray: &TextLine) -> Option<usize> {
    let shares_row = |line: &TextLine| {
        let overlap = line.bounds.bottom.min(stray.bounds.bottom) - line.bounds.top.max(stray.bounds.top);
        overlap > MAX_TURN_MISS * line.bounds.height().min(stray.bounds.height())
    };
    let gap = |line: &TextLine| {
        (line.bounds.left - stray.bounds.right)
            .max(stray.bounds.left - line.bounds.right)
            .max(0.0)
    };
    let off_row = |line: &TextLine| (line.bounds.center_y() - stray.bounds.center_y()).abs();
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| !line.words.is_empty() && shares_row(line))
        .min_by(|(_, left), (_, right)| {
            gap(left)
                .total_cmp(&gap(right))
                .then(off_row(left).total_cmp(&off_row(right)))
        })
        .map(|(index, _)| index)
}

/// The second read's lines and the frames left to map them by: turned onto the default read's
/// pixels when its raster is turned against them, and as read otherwise.
pub(super) fn align(
    primary: &[TextLine],
    candidate: Vec<TextLine>,
    frames: Option<(PageFrame, PageFrame)>,
) -> (Vec<TextLine>, Option<(PageFrame, PageFrame)>) {
    match page_turn(primary, &candidate, frames) {
        Some(turn) => (turn_lines(candidate, turn, frames), None),
        None => (candidate, frames),
    }
}
