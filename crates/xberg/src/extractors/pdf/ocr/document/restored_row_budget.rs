//! The restored native rows that the page's final OCR text does not already hold.
//!
//! A restored row is dropped when the kept OCR text holds a copy of it: one unused OCR word for each
//! word of the row, with the case of the row, in the order of the row. Between two words of a copy
//! the OCR text holds nothing, or whole OCR lines (at most two, none blank), or one other word on
//! the same line. That one word is allowed only where the row itself holds a leader between those
//! two words, and only when it is no word of the native layer. A leader is a dot or a bullet, or a
//! run of at least two leader signs. One rule sign alone, such as a hyphen, is no leader. A sign
//! between two words of the row, such as a multiplication sign, never allows it. A row with no such
//! copy is written whole. A number keeps its sign: `.5` is not `5`, and a number with a sign that
//! stands alone before it is only a copy of a number with that sign. A minus that stands alone between
//! two numbers is a range or a negative amount, a number in brackets can be a negative amount, and a
//! comparison, currency or percent sign that stands alone beside a number is part of its value.
//!
//! Rows claim their copies longest row first, and one OCR word serves one row. Per page, a word is
//! spent as often as the OCR text holds it, minus the copies that belong to native rows that are not
//! restored. Words that the OCR text holds in other places do not make a copy of a row.
//!
//! The text layer is exact for case and signs, and OCR is not. A copy is a run with the case of the
//! row. A run that differs from the row only in case, or only lacks such a sign or such brackets,
//! misreads it: the row is written, the run is spent, and each OCR line that the run fills whole
//! leaves the page. A run that holds another sign than the row, or a sign or brackets that the row
//! lacks, is no copy: which of the two is right is not known, so both are written. ~keep

use super::{LayerFirst, MisreadOcrRow, line_key};

/// The punctuation trimmed from the ends of a token. A sign, a hyphen or a slash stays: `-100`
/// and `100` are two words. ~keep
const CLAUSE_PUNCTUATION: &[char] = &['.', ',', ';', ':', '!', '?', '(', ')', '[', ']', '"', '\''];

/// The characters of a leader or bullet token: dots, rules and bullets. A token with any other
/// character and no letter or digit is a sign. ~keep
const LEADER_CHARACTERS: &str = ".·…_-—–=~*|•▪●■□◦○\u{f0a7}";

/// The dots and the bullets among the leader characters. One of them is a leader. One rule sign
/// alone is not: a hyphen between two words is a hyphen. ~keep
const LONE_LEADERS: &str = ".·…•▪●■□◦○\u{f0a7}";

/// The fewest leader characters of a leader that holds no dot and no bullet. ~keep
const LEADER_RUN: usize = 2;

/// The most OCR lines from the line of one word of a copy to the line of the next word. Two whole
/// lines may stand between them. ~keep
const MAX_LINE_STEP: usize = 3;

/// The signs that stand before a number and belong to its value. Dashes count as a minus. ~keep
const LEADING_SIGNS: &str = "+-<>≤≥±≈~=×÷/#$€£¥";

/// The signs that stand after a number and belong to its value. ~keep
const TRAILING_SIGNS: &str = "%‰°$€£¥";

/// The signs that make another number when only the OCR text holds them. OCR reads specks as some of
/// the other signs. ~keep
const DECIDING_SIGNS: &str = "+-<>≤≥";

/// Value signs that stay a mark when they touch a number on its left. A plus or minus attached to
/// the number stays part of its word, so `-100` and `100` remain different words. ~keep
const ATTACHED_LEADING_SIGNS: &str = "<>≤≥±≈~=×÷#$€£¥";

pub(crate) type Budget = ahash::AHashMap<String, usize>;
type Places = ahash::AHashMap<String, Vec<usize>>;

/// The restored rows of `first` that the OCR text does not hold.
///
/// The OCR rows at the `removed` line numbers leave the page, so their words are not counted. A
/// word the layer holds in a row that is not restored is held there, so the OCR copy of it belongs
/// to that row. A row that is written stays byte for byte. An OCR line that a misread copy fills
/// whole is added to `misread_ocr_rows`. ~keep
pub(super) fn without_covered_words(
    first: &LayerFirst,
    ocr_text: &str,
    removed: &ahash::AHashSet<usize>,
) -> LayerFirst {
    let kept_ocr: Vec<(usize, &str)> = ocr_text
        .lines()
        .enumerate()
        .filter(|(at, _)| !removed.contains(at))
        .collect();
    let mut budget = word_counts(kept_ocr.iter().map(|(_, line)| *line));
    let layer = word_counts(first.source_layer.lines());
    let mut run = OcrWords::new(&kept_ocr, &layer);
    let restored = word_counts(first.lines.lines());
    for (word, held) in &layer {
        let elsewhere = held.saturating_sub(restored.get(word).copied().unwrap_or(0));
        if let Some(left) = budget.get_mut(word) {
            *left = left.saturating_sub(elsewhere);
        }
    }
    let lines = written_lines(&first.lines, &mut budget, &mut run);
    let mut misread_ocr_rows = first.misread_ocr_rows.clone();
    if !run.filled.is_empty() {
        let keys: Vec<String> = ocr_text.lines().map(line_key).collect();
        misread_ocr_rows.extend(
            run.filled
                .iter()
                .map(|&at| MisreadOcrRow::at_line(at, &keys[at], String::new())),
        );
    }
    LayerFirst {
        band_rule: first.band_rule,
        lines,
        lost_glyphs: first.lost_glyphs,
        source_layer: first.source_layer.clone(),
        misread_ocr_rows,
    }
}

fn written_lines(lines: &str, budget: &mut Budget, run: &mut OcrWords) -> String {
    let rows: Vec<&str> = lines.split('\n').collect();
    let needs: Vec<Budget> = rows.iter().map(|row| word_counts(std::iter::once(*row))).collect();
    let mut claim_order: Vec<usize> = (0..rows.len()).collect();
    claim_order.sort_by_key(|&at| std::cmp::Reverse(needs[at].values().sum::<usize>()));
    let mut copies: Vec<Option<Copy>> = vec![None; rows.len()];
    for at in claim_order {
        let need = &needs[at];
        let Some(copy) = holds(budget, need).then(|| run.take(rows[at])).flatten() else {
            continue;
        };
        spend(budget, need);
        copies[at] = Some(copy);
    }
    if !copies.contains(&Some(Copy::Exact)) {
        return lines.to_string();
    }
    let mut collapsed: Vec<&str> = Vec::new();
    for (row, copy) in rows.into_iter().zip(&copies) {
        if *copy == Some(Copy::Exact) {
            continue;
        }
        if row.trim().is_empty() && collapsed.last().is_none_or(|last| last.trim().is_empty()) {
            continue;
        }
        collapsed.push(row);
    }
    while collapsed.last().is_some_and(|last| last.trim().is_empty()) {
        collapsed.pop();
    }
    collapsed.join("\n")
}

/// How the OCR text holds a restored row: as it is, or only once case and the signs and brackets that
/// it lacks are ignored. ~keep
#[derive(Clone, Copy, PartialEq, Eq)]
enum Copy {
    Exact,
    Misread,
}

/// The marks of a number that are no part of its word. ~keep
#[derive(Clone, Copy, Default)]
struct Marks {
    /// The sign that stands alone before the number, unless it is part of the word.
    before: Option<char>,
    /// The sign that stands alone after the number.
    after: Option<char>,
    /// The opening bracket of the number, `(` or `[`, also when only its closing one is there.
    bracket: Option<char>,
}

/// How an OCR word holds the marks of a native word. ~keep
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    Same,
    Lacks,
    Differs,
}

impl Marks {
    /// How an OCR word with the marks `read` holds these marks of a native word. ~keep
    fn read_as(self, read: Marks) -> Reading {
        let sign = |own: Option<char>, read: Option<char>| match (own, read) {
            (Some(own), Some(read)) if own != read => Reading::Differs,
            (Some(_), None) => Reading::Lacks,
            (None, Some(read)) if DECIDING_SIGNS.contains(read) => Reading::Differs,
            _ => Reading::Same,
        };
        let bracket = match (self.bracket, read.bracket) {
            (own, read) if own == read => Reading::Same,
            (Some(_), None) => Reading::Lacks,
            _ => Reading::Differs,
        };
        let all = [sign(self.before, read.before), sign(self.after, read.after), bracket];
        [Reading::Differs, Reading::Lacks]
            .into_iter()
            .find(|reading| all.contains(reading))
            .unwrap_or(Reading::Same)
    }
}

/// One word of the kept OCR text: with its case, folded, its marks, and the place of its line among
/// the kept lines. ~keep
struct Token {
    exact: String,
    folded: String,
    marks: Marks,
    line: usize,
}

/// The words of the kept OCR text in reading order, and which of them a dropped or misread row has
/// used. `filled` holds the lines that misread copies fill whole. ~keep
struct OcrWords<'a> {
    words: Vec<Token>,
    used: Vec<bool>,
    filled: Vec<usize>,
    /// The first word of each kept line, and the word count as the last entry.
    line_start: Vec<usize>,
    /// The line number of each kept line.
    line_number: Vec<usize>,
    /// For each position, how many blank-line barriers lie before it.
    barriers_before: Vec<usize>,
    exact_places: Places,
    folded_places: Places,
    /// The words of the native layer, folded.
    layer: &'a Budget,
}

impl<'a> OcrWords<'a> {
    fn new(lines: &[(usize, &str)], layer: &'a Budget) -> Self {
        let mut words: Vec<Token> = Vec::new();
        let mut line_start = Vec::with_capacity(lines.len() + 1);
        let mut line_number = Vec::with_capacity(lines.len());
        for (place, &(number, text)) in lines.iter().enumerate() {
            line_start.push(words.len());
            line_number.push(number);
            for (exact, marks) in signed_words(text) {
                words.push(Token {
                    folded: exact.to_lowercase(),
                    exact,
                    marks,
                    line: place,
                });
            }
            // A blank line is a barrier: it holds an empty word, which no row has.
            if text.trim().is_empty() {
                words.push(Token {
                    exact: String::new(),
                    folded: String::new(),
                    marks: Marks::default(),
                    line: place,
                });
            }
        }
        line_start.push(words.len());
        let mut barriers_before = Vec::with_capacity(words.len() + 1);
        let mut barriers = 0;
        let (mut exact_places, mut folded_places) = (Places::new(), Places::new());
        for (at, token) in words.iter().enumerate() {
            barriers_before.push(barriers);
            if token.exact.is_empty() {
                barriers += 1;
                continue;
            }
            exact_places.entry(token.exact.clone()).or_default().push(at);
            folded_places.entry(token.folded.clone()).or_default().push(at);
        }
        barriers_before.push(barriers);
        Self {
            used: vec![false; words.len()],
            words,
            filled: Vec::new(),
            line_start,
            line_number,
            barriers_before,
            exact_places,
            folded_places,
            layer,
        }
    }

    /// Marks the best unused copy of the words of `row` as used: a copy with the case and the marks of
    /// the row first, else a run that misreads only those. Returns `None` and marks nothing when the OCR
    /// text holds neither. ~keep
    fn take(&mut self, row: &str) -> Option<Copy> {
        let (need, marks): (Vec<String>, Vec<Marks>) = signed_words(row).into_iter().unzip();
        if need.is_empty() {
            return None;
        }
        let leaders = leader_gaps(row, need.len());
        if let Some(places) = self.best_copy(&need, &marks, &leaders, Copy::Exact) {
            for place in places {
                self.used[place] = true;
            }
            return Some(Copy::Exact);
        }
        let folded: Vec<String> = need.iter().map(|word| word.to_lowercase()).collect();
        let places = self.best_copy(&folded, &marks, &leaders, Copy::Misread)?;
        let run = places[0]..places[places.len() - 1] + 1;
        self.used[run.clone()].fill(true);
        self.fill_lines(run);
        Some(Copy::Misread)
    }

    /// The places of the words of the best copy: anchored on the rarest word of the row, each other
    /// word taken as the nearest unused word that the gap rule allows. An exact copy that leaves the
    /// fewest other words in its lines wins, and the search stops at the first copy that leaves none.
    /// A copy that misreads the row is one unbroken run. ~keep
    fn best_copy(&self, need: &[String], marks: &[Marks], leaders: &[bool], kind: Copy) -> Option<Vec<usize>> {
        let places = match kind {
            Copy::Exact => &self.exact_places,
            Copy::Misread => &self.folded_places,
        };
        let mut anchor = 0;
        let mut fewest = usize::MAX;
        for (at, word) in need.iter().enumerate() {
            let held = places.get(word)?.len();
            if held < fewest {
                (anchor, fewest) = (at, held);
            }
        }
        let mut best: Option<(usize, Vec<usize>)> = None;
        for &start in &places[&need[anchor]] {
            if self.used[start] {
                continue;
            }
            let Some(copy) = self.walk(places, need, leaders, anchor, start, kind) else {
                continue;
            };
            let holds_marks = |(own, &place): (&Marks, &usize)| match own.read_as(self.words[place].marks) {
                Reading::Same => true,
                Reading::Lacks => kind == Copy::Misread,
                Reading::Differs => false,
            };
            if !marks.iter().zip(&copy).all(holds_marks) {
                continue;
            }
            if kind == Copy::Misread {
                return Some(copy);
            }
            let others = self.other_words_in_lines(&copy);
            if others == 0 {
                return Some(copy);
            }
            if best.as_ref().is_none_or(|(held, _)| others < *held) {
                best = Some((others, copy));
            }
        }
        best.map(|(_, copy)| copy)
    }

    /// How many words of the lines that `copy` spans are not in it.
    fn other_words_in_lines(&self, copy: &[usize]) -> usize {
        let first = self.line_start[self.words[copy[0]].line];
        let last = self.line_start[self.words[copy[copy.len() - 1]].line + 1];
        last - first - copy.len()
    }

    fn walk(
        &self,
        places: &Places,
        need: &[String],
        leaders: &[bool],
        anchor: usize,
        start: usize,
        kind: Copy,
    ) -> Option<Vec<usize>> {
        let mut copy = vec![0; need.len()];
        copy[anchor] = start;
        for at in anchor + 1..need.len() {
            copy[at] = self.neighbour(&places[&need[at]], copy[at - 1], true, leaders[at - 1], kind)?;
        }
        for at in (0..anchor).rev() {
            copy[at] = self.neighbour(&places[&need[at]], copy[at + 1], false, leaders[at], kind)?;
        }
        Some(copy)
    }

    /// The nearest unused place in `at` after (or before) `from` that the gap rule allows.
    fn neighbour(&self, at: &[usize], from: usize, after: bool, leader: bool, kind: Copy) -> Option<usize> {
        let near = |place: usize| self.words[place].line.abs_diff(self.words[from].line) <= MAX_LINE_STEP;
        let fits = |place: usize| {
            !self.used[place]
                && if after {
                    self.gap_fits(from, place, leader, kind)
                } else {
                    self.gap_fits(place, from, leader, kind)
                }
        };
        if after {
            let first = at.partition_point(|&place| place <= from);
            at[first..]
                .iter()
                .copied()
                .take_while(|&place| near(place))
                .find(|&place| fits(place))
        } else {
            let end = at.partition_point(|&place| place < from);
            at[..end]
                .iter()
                .rev()
                .copied()
                .take_while(|&place| near(place))
                .find(|&place| fits(place))
        }
    }

    /// Whether the words at `early` and `late` may stand next to each other in a copy: nothing
    /// between them, or whole lines between them, or one other word on their line at a leader.
    fn gap_fits(&self, early: usize, late: usize, leader: bool, kind: Copy) -> bool {
        if late == early + 1 {
            return true;
        }
        if kind == Copy::Misread {
            return false;
        }
        let (a, b) = (&self.words[early], &self.words[late]);
        if late == early + 2 && a.line == b.line {
            let between = &self.words[early + 1].folded;
            return leader && !self.layer.contains_key(between.rsplit(' ').next().unwrap_or(between));
        }
        self.words[early + 1].line != a.line
            && self.words[late - 1].line != b.line
            && self.barriers_before[late] == self.barriers_before[early + 1]
    }

    /// Notes each line that holds a word of `run` and has every word in it. A line with no word,
    /// such as a rule or a bullet, between two lines of the run stays. ~keep
    fn fill_lines(&mut self, run: std::ops::Range<usize>) {
        let first = self.words[run.start].line;
        let last = self.words[run.end - 1].line;
        for line in first..=last {
            let (from, to) = (self.line_start[line], self.line_start[line + 1]);
            if from < to && from >= run.start && to <= run.end {
                self.filled.push(self.line_number[line]);
            }
        }
    }
}

/// For each word of `row`, whether the tokens after it and before the next word hold a leader and
/// no sign. A token with no letter or digit is a leader token when every character of it is a leader
/// character, and a sign otherwise. The leader tokens of a gap make a leader when one of them holds
/// a dot or a bullet, or when they hold at least `LEADER_RUN` leader characters. ~keep
fn leader_gaps(row: &str, words: usize) -> Vec<bool> {
    let mut run = vec![0; words];
    let mut dotted = vec![false; words];
    let mut sign = vec![false; words];
    let mut seen = 0;
    for token in row.split_whitespace() {
        if exact_word(token).is_some() {
            seen += 1;
        } else if seen > 0 {
            let gap = seen - 1;
            if token.chars().all(|c| LEADER_CHARACTERS.contains(c)) {
                run[gap] += token.chars().count();
                dotted[gap] |= token.chars().any(|c| LONE_LEADERS.contains(c));
            } else {
                sign[gap] = true;
            }
        }
    }
    (0..words)
        .map(|gap| !sign[gap] && (dotted[gap] || run[gap] >= LEADER_RUN))
        .collect()
}

/// Whether `budget` holds every word of `need`, as often as `need` holds it. ~keep
pub(crate) fn holds(budget: &Budget, need: &Budget) -> bool {
    need.iter()
        .all(|(key, count)| budget.get(key).is_some_and(|left| left >= count))
}

/// Takes the words of `need` out of `budget`. ~keep
pub(crate) fn spend(budget: &mut Budget, need: &Budget) {
    for (key, count) in need {
        if let Some(left) = budget.get_mut(key) {
            *left = left.saturating_sub(*count);
        }
    }
}

/// The words of `lines` and how often each occurs. ~keep
pub(crate) fn word_counts<'a>(lines: impl Iterator<Item = &'a str>) -> Budget {
    let mut counts = Budget::new();
    for token in lines.flat_map(str::split_whitespace) {
        if let Some(key) = word(token) {
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    counts
}

/// The lower-case token without clause punctuation, or `None` for a token with no letter or
/// digit, such as a bullet or a rule. A one-character token is a word: its value decides. ~keep
fn word(token: &str) -> Option<String> {
    exact_word(token).map(|exact| exact.to_lowercase())
}

/// The token without clause punctuation, with its case. A single decimal separator before a digit
/// is part of the number. ~keep
fn exact_word(token: &str) -> Option<String> {
    exact_word_parts(token).map(|(word, _, _)| word)
}

/// `exact_word` with the value signs that touch the number peeled off as marks, so a sign written
/// beside its number matches the same sign written apart from it. A word with no letter or digit
/// has no word. ~keep
fn exact_word_parts(token: &str) -> Option<(String, Option<char>, Option<char>)> {
    let end = token.trim_end_matches(CLAUSE_PUNCTUATION);
    let rest = end.trim_start_matches(CLAUSE_PUNCTUATION);
    let lead = &end[..end.len() - rest.len()];
    let separator = rest.starts_with(char::is_numeric)
        && lead
            .strip_suffix(['.', ','])
            .is_some_and(|before| !before.ends_with(['.', ',']));
    let trimmed = &end[end.len() - rest.len() - usize::from(separator)..];
    if !trimmed.chars().any(char::is_alphanumeric) {
        return None;
    }
    let mut word = trimmed.to_string();
    let mut after = None;
    while let Some(last) = word.chars().next_back() {
        let prefix = &word[..word.len() - last.len_utf8()];
        if !TRAILING_SIGNS.contains(last) || !prefix.chars().any(char::is_numeric) {
            break;
        }
        after = Some(last);
        word.truncate(prefix.len());
    }
    let mut before = None;
    while let Some(first) = word.chars().next() {
        let rest = &word[first.len_utf8()..];
        if !ATTACHED_LEADING_SIGNS.contains(first) || !rest.starts_with(char::is_numeric) {
            break;
        }
        before = Some(first);
        word = rest.to_string();
    }
    Some((word, before, after))
}

/// The words of one line as `exact_word` gives them, with the marks of each number. A plus or minus
/// that stands alone before a number stays with it (`- 100` is `- 100`, not `100`) when it opens the
/// line or a cell, or follows a word that ends in no digit. Every other sign beside it is a mark. ~keep
fn signed_words(line: &str) -> Vec<(String, Marks)> {
    let is_number = |word: &str| word.chars().find(|c| c.is_alphanumeric()).is_some_and(char::is_numeric);
    let mut words: Vec<(String, Marks)> = Vec::new();
    let mut opens = true;
    let mut sign = None;
    let mut bracket = None;
    for token in line.split_whitespace() {
        let Some((word, attached_before, attached_after)) = exact_word_parts(token) else {
            let previous = words.last_mut().filter(|_| !opens && sign.is_none());
            match (lone_sign(token), token) {
                (Some(own), _) => {
                    if let Some((_, marks)) = previous
                        && TRAILING_SIGNS.contains(own)
                        && marks.after.is_none()
                    {
                        marks.after = Some(own);
                    } else {
                        sign = Some(own);
                    }
                }
                (None, "(" | "[") => bracket = token.chars().next(),
                (None, ")" | "]") => {
                    if let Some((_, marks)) = previous {
                        marks.bracket = marks.bracket.or(opening_bracket(token));
                    }
                }
                (None, _) => {
                    sign = None;
                    bracket = None;
                }
            }
            opens |= token == "|";
            continue;
        };
        let (before, held) = (sign.take(), bracket.take());
        if !is_number(&word) {
            opens = !word
                .chars()
                .rfind(|c| c.is_alphanumeric())
                .is_some_and(char::is_numeric);
            words.push((word, Marks::default()));
            continue;
        }
        let before = before.or(attached_before);
        let part_of_word = before.filter(|own| opens && held.is_none() && matches!(own, '+' | '-'));
        let marks = Marks {
            before: before.filter(|_| part_of_word.is_none()),
            after: attached_after,
            bracket: held
                .or(token.chars().next().filter(|first| matches!(first, '(' | '[')))
                .or_else(|| opening_bracket(token.trim_end_matches(['.', ',', ';', ':']))),
        };
        opens = !word
            .chars()
            .rfind(|c| c.is_alphanumeric())
            .is_some_and(char::is_numeric);
        words.push(match part_of_word {
            Some(own) => (format!("{own} {word}"), marks),
            None => (word, marks),
        });
    }
    words
}

/// The sign that `token` alone is, with every dash as `-`. ~keep
fn lone_sign(token: &str) -> Option<char> {
    let mut characters = token.chars();
    let own = match characters.next()? {
        '\u{2212}' | '\u{2013}' | '\u{2014}' => '-',
        other => other,
    };
    (characters.next().is_none() && (LEADING_SIGNS.contains(own) || TRAILING_SIGNS.contains(own))).then_some(own)
}

/// The opening bracket that belongs to the closing one at the end of `token`. ~keep
fn opening_bracket(token: &str) -> Option<char> {
    match token.chars().next_back()? {
        ')' => Some('('),
        ']' => Some('['),
        _ => None,
    }
}
