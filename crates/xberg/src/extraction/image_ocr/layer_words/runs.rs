//! Which words of a read are the words of the text layer, decided by runs of words.
//!
//! A layer can lie off its print by most of a row, so the box of one word does not tell its copy from
//! the equal word of the next row. The words beside it do: the words of a printed row all lie off by
//! the same distance. ~keep

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;

use super::{Extent, LayerWord, is_word};

/// The words of a run. Two equal words in one order can be chance.
const MIN_RUN: usize = 3;

/// How many copies of a word, the nearest ones, a run can go through.
const NEAREST_COPIES: usize = 8;

/// The least share of the narrower of two boxes that a word and its copy have in common along the row.
/// Two words printed side by side share almost nothing, though their boxes can meet. ~keep
const MIN_SHARE_ALONG: f64 = 0.25;

/// How many words back in the read a run looks for its last word. Misread words lie between them.
const REACH: usize = 64;

/// The most work of the matching of one read, 12 times the most of a page of the public documents. The
/// work is the pairs of a word and a copy of it, the pairs of two such pairs that can follow each other,
/// and the steps back over a run. The looks at the words that the layer lacks have the same limit,
/// counted on their own. ~keep
const MAX_WORK: usize = 20_000_000;

/// How much the distance from word to copy can change between two words of a run: a share of the way
/// between them, because a read can be wider than its layer, and a share of the height of a word.
const DRIFT: f64 = 0.15;
const SLACK: f64 = 0.35;

/// How much more it can change along the row, in letters.
const SLACK_IN_LETTERS: f64 = 0.7;

/// The positions of the copies of each word in the layer.
type Copies<'a> = HashMap<&'a str, Vec<usize>>;

/// A word of a read.
pub(super) struct ReadWord<'a> {
    pub(super) key: &'a str,
    /// The box of the word in the raster of the picture as it is stored, whose sides are 1 long.
    pub(super) place: Extent,
    /// The line of the text that holds the word, when the text has the word.
    pub(super) line: Option<usize>,
}

/// A word of the read with one of its copies.
type Pair<'a> = (&'a ReadWord<'a>, &'a LayerWord);

/// The best run that ends in a word of the read and one of its copies.
struct Step {
    word: usize,
    copy: usize,
    /// The words of the run that overlap their copies, then all its words.
    size: (usize, usize),
    before: Option<usize>,
}

/// For each word of `read`, the position of its copy in `layer`. No two words have the same copy.
/// Nothing when the matching needs more than [`MAX_WORK`].
///
/// The words of a run have copies in one row or in rows beside it, all moved by the same distance. The
/// longest run takes its copies first. A word that is in no run takes a copy
/// at its own place, and beside a run only one that moved like the run. When neither box holds the
/// middle of the other along the row, it takes no copy that a word which the layer lacks holds the
/// middle of and shares more of ([`Lacked::leave`]).
///
/// The words of a slanted line all have the box of the line, which does not tell beside which value a
/// sign stands. A sign takes a copy in such a box only between the same words. ~keep
#[cfg(test)]
pub(super) fn copies_of(read: &[ReadWord<'_>], layer: &[&LayerWord]) -> Option<Vec<Option<usize>>> {
    let allowed = vec![true; layer.len()];
    copies_of_allowed(read, layer, &allowed)
}

/// [`copies_of`] where only the copies `allowed` prints may be chosen. The whole `layer` is still
/// seen by the neighbor and box checks, so a word the output leaves out still tells which words
/// stand beside a sign. ~keep
pub(super) fn copies_of_allowed(
    read: &[ReadWord<'_>],
    layer: &[&LayerWord],
    allowed: &[bool],
) -> Option<Vec<Option<usize>>> {
    let by_key = by_key(layer);
    let stand_in_one_line = |one: &ReadWord<'_>, other: &ReadWord<'_>| one.line == other.line;
    let copies_for = |index: usize| -> Vec<usize> {
        by_key.get(read[index].key).map_or_else(Vec::new, |copies| {
            copies.iter().copied().filter(|&copy| allowed[copy]).collect()
        })
    };
    let can_take = |index: usize, copy: usize| {
        allowed[copy]
            && (is_word(read[index].key)
                || !shares_its_box(layer, copy)
                || has_the_same_neighbors(read, layer, index, copy, stand_in_one_line))
    };

    let mut copies = vec![None; read.len()];
    let mut is_taken = vec![false; layer.len()];
    let nearest_for = |index: usize| {
        let copies = copies_for(index);
        nearest(
            &read[index],
            copies.into_iter().filter(|copy| can_take(index, *copy)).collect(),
            layer,
        )
    };
    let steps = steps(read, layer, pairs(read, &by_key)?, nearest_for)?;
    let mut ends: Vec<usize> = (0..steps.len()).collect();
    ends.sort_by(|left, right| steps[*right].size.cmp(&steps[*left].size));
    for end in ends {
        let run: Vec<&Step> = run_to(end, &steps)
            .take_while(|step| copies[step.word].is_none() && !is_taken[step.copy])
            .collect();
        if run.len() >= MIN_RUN {
            for step in run {
                copies[step.word] = Some(step.copy);
                is_taken[step.copy] = true;
            }
        }
    }

    let in_run = copies.clone();
    let lacked = Lacked::of(read, layer, &by_key, |index| in_run[index].is_some());
    for (index, word) in read.iter().enumerate().filter(|(index, _)| in_run[*index].is_none()) {
        let moved_like_the_run_beside_it = |copy: usize| {
            let pair = (word, layer[copy]);
            let beside = [
                index.checked_sub(2),
                index.checked_sub(1),
                Some(index + 1),
                Some(index + 2),
            ];
            let mut in_row = beside
                .into_iter()
                .flatten()
                .filter_map(|other| {
                    let copy = (*in_run.get(other)?)?;
                    Some((other, (&read[other], layer[copy])))
                })
                .filter(|(_, other)| share_a_row(other.1, pair.1))
                .peekable();
            let is_alone = in_row.peek().is_none();
            is_alone
                || in_row.any(|(at, other)| {
                    if at < index {
                        follows_in_row(other, pair)
                    } else {
                        follows_in_row(pair, other)
                    }
                })
        };
        let own = copies_for(index).into_iter().find(|&copy| {
            !is_taken[copy]
                && lies_at(layer[copy], &word.place)
                && can_take(index, copy)
                && moved_like_the_run_beside_it(copy)
                && lacked.leave(layer[copy], &word.place)
        });
        if let Some(copy) = own {
            copies[index] = own;
            is_taken[copy] = true;
        }
    }
    lacked.is_in_limit().then_some(copies)
}

/// The words of a read that the layer lacks at their place. One of them can be the print of a word of
/// the layer that the engine read in another way.
struct Lacked<'a> {
    words: Vec<&'a ReadWord<'a>>,
    /// The words looked at so far.
    work: Cell<usize>,
}

impl<'a> Lacked<'a> {
    /// A word that `has_copy` is not lacked.
    fn of(
        read: &'a [ReadWord<'a>],
        layer: &[&LayerWord],
        by_key: &Copies<'_>,
        has_copy: impl Fn(usize) -> bool,
    ) -> Self {
        let lies_at_a_copy = |word: &ReadWord<'_>| {
            let mut copies = by_key.get(word.key).into_iter().flatten();
            copies.any(|&copy| lies_at(layer[copy], &word.place))
        };
        let lacked = read
            .iter()
            .enumerate()
            .filter(|(index, word)| !has_copy(*index) && !lies_at_a_copy(word));
        Self {
            words: lacked.map(|(_, word)| word).collect(),
            work: Cell::new(0),
        }
    }

    /// Whether these words leave `copy` to the word read at `place`.
    ///
    /// A box that holds the middle of the other along the row is at its copy. A box that only shares a
    /// part of the copy can be the equal word beside it. The print of the copy is then the word that
    /// holds the middle of the copy and shares more of it, and when the layer lacks that word, the
    /// engine read the print in another way: the copy is the copy of no word. A mark over one end of
    /// the copy is not its print. A word that the layer holds at its own place is the next word of
    /// a line that lies off its copy, and takes nothing. ~keep
    fn leave(&self, copy: &LayerWord, place: &Extent) -> bool {
        let (layer, along) = (&copy.place, copy.along);
        if holds_middle(layer, place, along) || holds_middle(place, layer, along) {
            return true;
        }
        if !self.is_in_limit() {
            return false;
        }
        self.work.set(self.work.get() + self.words.len());
        let shared = shared_along(copy, place);
        !self.words.iter().any(|word| {
            holds_middle(layer, &word.place, 1 - along)
                && holds_middle(&word.place, layer, along)
                && shared_along(copy, &word.place) > shared
        })
    }

    fn is_in_limit(&self) -> bool {
        self.work.get() <= MAX_WORK
    }
}

fn by_key<'a>(layer: &[&'a LayerWord]) -> Copies<'a> {
    let mut by_key = Copies::new();
    for (index, copy) in layer.iter().enumerate() {
        by_key.entry(&copy.key).or_default().push(index);
    }
    by_key
}

/// How many pairs of a word of `read` and a copy of it there are. Nothing for more than [`MAX_WORK`].
fn pairs(read: &[ReadWord<'_>], by_key: &Copies<'_>) -> Option<usize> {
    let pairs = read.iter().map(|word| by_key.get(word.key).map_or(0, Vec::len)).sum();
    (pairs <= MAX_WORK).then_some(pairs)
}

/// [`copies_in_line_boxes`] where only the copies `allowed` prints may be chosen. ~keep
pub(super) fn copies_in_line_boxes_allowed(
    read: &[ReadWord<'_>],
    layer: &[&LayerWord],
    allowed: &[bool],
) -> Option<Vec<Option<usize>>> {
    let by_key = by_key(layer);
    pairs(read, &by_key)?;
    let lacked = Lacked::of(read, layer, &by_key, |_| false);
    let stand_in_one_line = |one: &ReadWord<'_>, other: &ReadWord<'_>| one.place == other.place;
    let mut is_taken = vec![false; layer.len()];
    let copies = read.iter().enumerate().map(|(index, word)| {
        let is_whole_line = index
            .checked_sub(1)
            .and_then(|previous| read.get(previous))
            .is_some_and(|other| stand_in_one_line(word, other))
            || read.get(index + 1).is_some_and(|other| stand_in_one_line(word, other));
        let own = by_key.get(word.key).into_iter().flatten().copied().find(|&copy| {
            allowed[copy]
                && !is_taken[copy]
                && (lies_at(layer[copy], &word.place) || (is_whole_line && lies_in_wide_line(layer[copy], &word.place)))
                && (is_word(word.key) || has_the_same_neighbors(read, layer, index, copy, stand_in_one_line))
                && lacked.leave(layer[copy], &word.place)
        });
        if let Some(copy) = own {
            is_taken[copy] = true;
        }
        own
    });
    let copies: Vec<Option<usize>> = copies.collect();
    lacked.is_in_limit().then_some(copies)
}

/// Whether the words beside `read[index]` in its line are the words beside `layer[copy]`.
fn has_the_same_neighbors(
    read: &[ReadWord<'_>],
    layer: &[&LayerWord],
    index: usize,
    copy: usize,
    stand_in_one_line: impl Fn(&ReadWord<'_>, &ReadWord<'_>) -> bool,
) -> bool {
    [-1, 1].into_iter().all(|side| {
        let word = index.checked_add_signed(side).and_then(|other| read.get(other));
        let Some(word) = word.filter(|word| stand_in_one_line(word, &read[index])) else {
            return true;
        };
        let beside = copy.checked_add_signed(side).and_then(|other| layer.get(other));
        beside.is_some_and(|beside| {
            beside.key == word.key && layer[copy].on_page.checked_add_signed(side) == Some(beside.on_page)
        })
    })
}

/// Whether the word before or after `layer[copy]` has the same box, the box of their whole line.
fn shares_its_box(layer: &[&LayerWord], copy: usize) -> bool {
    [-1, 1].into_iter().any(|side| {
        let beside = copy.checked_add_signed(side).and_then(|other| layer.get(other));
        beside.is_some_and(|beside| beside.place == layer[copy].place)
    })
}

/// The steps of the run that ends in `steps[end]`, from its last word to its first.
fn run_to(end: usize, steps: &[Step]) -> impl Iterator<Item = &Step> {
    std::iter::successors(Some(&steps[end]), |step| step.before.map(|index| &steps[index]))
}

/// The best run that ends in each word of `read` and each of its copies, which `copies_for` gives.
/// A run goes through each copy once: the box of a copy can be so wide that it overlaps the same word
/// of the read more than once.
///
/// `work` is the work before the search. Nothing when the search passes [`MAX_WORK`]. ~keep
fn steps(
    read: &[ReadWord<'_>],
    layer: &[&LayerWord],
    mut work: usize,
    copies_for: impl Fn(usize) -> Vec<usize>,
) -> Option<Vec<Step>> {
    let mut steps: Vec<Step> = Vec::new();
    let mut of_word: Vec<Range<usize>> = Vec::with_capacity(read.len());
    for (index, word) in read.iter().enumerate() {
        let first = steps.len();
        for copy in copies_for(index) {
            let pair = (word, layer[copy]);
            let own = usize::from(overlaps(&layer[copy].place, &word.place));
            let mut best = Step {
                word: index,
                copy,
                size: (own, 1),
                before: None,
            };
            for other in (index.saturating_sub(REACH)..index).rev() {
                let follows = match (read[other].line, word.line) {
                    (Some(line), Some(own)) if line == own => follows_in_row,
                    (Some(line), Some(own)) if line + 1 == own => follows_in_next_row,
                    _ => continue,
                };
                for before in of_word[other].clone() {
                    work += 1;
                    if work > MAX_WORK {
                        return None;
                    }
                    let step = &steps[before];
                    let size = (step.size.0 + own, step.size.1 + 1);
                    if step.size.0 > 0
                        && size > best.size
                        && follows((&read[other], layer[step.copy]), pair)
                        && run_to(before, &steps)
                            .inspect(|_| work += 1)
                            .all(|step| step.copy != copy)
                    {
                        best.size = size;
                        best.before = Some(before);
                    }
                }
            }
            steps.push(best);
        }
        of_word.push(first..steps.len());
    }
    Some(steps)
}

/// The nearest of `near`, the copies of `word`, that overlap it. The box of a sign is too small for that,
/// so any copy of a sign can count. ~keep
fn nearest(word: &ReadWord<'_>, mut near: Vec<usize>, layer: &[&LayerWord]) -> Vec<usize> {
    let distance = |copy: &usize| {
        let [across, down] = [0, 1].map(|axis| middle(&layer[*copy].place, axis) - middle(&word.place, axis));
        across * across + down * down
    };
    near.retain(|copy| !is_word(word.key) || overlaps(&layer[*copy].place, &word.place));
    near.sort_by(|left, right| distance(left).total_cmp(&distance(right)));
    near.truncate(NEAREST_COPIES);
    near
}

/// Whether the copies of `first` and `second` stand in one row, moved along it by the same distance. A
/// read box can take in the mark behind its word, so one equal edge is enough.
///
/// The words of a slanted line all have the box of the line, which does not tell where one of them
/// stands, so two copies with one box are in one row. ~keep
fn follows_in_row(first: Pair<'_>, second: Pair<'_>) -> bool {
    let way = distance(&first.1.place, &second.1.place, first.1.along);
    first.1.place == second.1.place
        || share_a_row(first.1, second.1)
            && change_along(first, second) <= DRIFT * way.abs() + SLACK_IN_LETTERS * letter(first.1)
}

/// Whether the copy of `second`, a word of the next line of the read, moved by the same distance as the
/// copy of `first`, along the row and across it.
fn follows_in_next_row(first: Pair<'_>, second: Pair<'_>) -> bool {
    let along = first.1.along;
    let across = 1 - along;
    let down = distance(&first.1.place, &second.1.place, across);
    let way = distance(&first.1.place, &second.1.place, along);
    change(first, second, |place| middle(place, across)) <= DRIFT * down.abs() + SLACK * height(first.1)
        && change_along(first, second) <= DRIFT * way.abs() + SLACK_IN_LETTERS * letter(first.1)
}

/// How much the distance from word to copy changes from `first` to `second`, measured at `point`.
fn change(first: Pair<'_>, second: Pair<'_>, point: impl Fn(&Extent) -> f64) -> f64 {
    let moved = |(word, copy): Pair<'_>| point(&word.place) - point(&copy.place);
    (moved(second) - moved(first)).abs()
}

/// The same along the row, at the start, the middle or the end of the words, where it is least.
fn change_along(first: Pair<'_>, second: Pair<'_>) -> f64 {
    let along = first.1.along;
    change(first, second, |place| middle(place, along))
        .min(change(first, second, |place| place[along]))
        .min(change(first, second, |place| place[along + 2]))
}

fn share_a_row(one: &LayerWord, other: &LayerWord) -> bool {
    let across = 1 - one.along;
    holds_middle(&one.place, &other.place, across) || holds_middle(&other.place, &one.place, across)
}

/// Whether `copy` is a word read at `read`, by the two boxes alone.
///
/// The engine can give a sign a box that reaches over the next row, so boxes that only touch are no
/// evidence. The copy must hold the middle of the read across its row. A box that spans two rows has
/// its middle in neither of them, so its word stays. Along the row, the boxes must have
/// [`MIN_SHARE_ALONG`] of the narrower one in common. For values, one box must also hold the
/// other's middle: adjacent equal values can overlap without being copies. Formula words can be
/// narrower than their print. The layer gives the direction of the row. ~keep
fn lies_at(copy: &LayerWord, read: &Extent) -> bool {
    let (layer, along) = (&copy.place, copy.along);
    let shared = shared_along(copy, read);
    let narrower = (layer[along + 2] - layer[along]).min(read[along + 2] - read[along]);
    let holds_along = holds_middle(layer, read, along) || holds_middle(read, layer, along);
    let is_value = copy.key.chars().any(|c| c.is_ascii_digit());
    holds_middle(layer, read, 1 - along)
        && shared > 0.0
        && shared >= MIN_SHARE_ALONG * narrower
        && (!is_value || holds_along)
}

/// A multiword line box can end partway through a narrow word. Its width is not evidence
/// about the position of an individual value unless the box is substantially wider than it.
fn lies_in_wide_line(copy: &LayerWord, read: &Extent) -> bool {
    let (layer, along) = (&copy.place, copy.along);
    let copy_width = layer[along + 2] - layer[along];
    let line_width = read[along + 2] - read[along];
    let shared = layer[along + 2].min(read[along + 2]) - layer[along].max(read[along]);
    holds_middle(layer, read, 1 - along)
        && copy_width > 0.0
        && line_width >= 4.0 * copy_width
        && shared >= MIN_SHARE_ALONG * copy_width
}

/// How much of the row `copy` and the box `read` have in common. Negative when they lie apart.
fn shared_along(copy: &LayerWord, read: &Extent) -> f64 {
    let (layer, along) = (&copy.place, copy.along);
    layer[along + 2].min(read[along + 2]) - layer[along].max(read[along])
}

fn holds_middle(one: &Extent, other: &Extent, axis: usize) -> bool {
    (one[axis]..=one[axis + 2]).contains(&middle(other, axis))
}

fn overlaps(one: &Extent, other: &Extent) -> bool {
    [0, 1]
        .into_iter()
        .all(|axis| one[axis] < other[axis + 2] && other[axis] < one[axis + 2])
}

fn middle(place: &Extent, axis: usize) -> f64 {
    (place[axis] + place[axis + 2]) / 2.0
}

fn distance(from: &Extent, to: &Extent, axis: usize) -> f64 {
    middle(to, axis) - middle(from, axis)
}

/// The height of a word across its row.
fn height(copy: &LayerWord) -> f64 {
    let across = 1 - copy.along;
    copy.place[across + 2] - copy.place[across]
}

/// The mean width of a letter of a word. The raster is not square, so the height does not give it.
fn letter(copy: &LayerWord) -> f64 {
    (copy.place[copy.along + 2] - copy.place[copy.along]) / copy.key.chars().count().max(1) as f64
}
