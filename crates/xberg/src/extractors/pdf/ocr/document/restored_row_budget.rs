//! The restored native rows that the page's final OCR text does not already hold.
//!
//! A restored row is dropped when the kept OCR text holds a copy of every word in it, copies the
//! rows before it did not use, and holds those words as one run in the order of the row. Any other
//! row is written whole. Per page, a word is spent as often as the OCR text holds it, minus the
//! copies that belong to native rows that are not restored. Words that the OCR text holds in
//! other places do not make a copy of a row.
//!
//! A row that the geometry placed has a region: the OCR lines that own its place, and the lines with no
//! box, such as the cells of a table. A copy outside its region is no copy. A restore with no geometry
//! has no region, so any line of the page holds a copy.
//!
//! The text layer is exact for case and OCR is not. A copy is a run with the case of the row. A run
//! that differs from the row only in case misreads it: the row is written, the run is spent, and
//! each OCR line that the run fills whole leaves the page. ~keep

use super::{LayerFirst, MisreadOcrRow, line_key};

/// The punctuation trimmed from the ends of a token. A sign, a hyphen or a slash stays: `-100`
/// and `100` are two words. ~keep
const CLAUSE_PUNCTUATION: &[char] = &['.', ',', ';', ':', '!', '?', '(', ')', '[', ']', '"', '\''];

type Budget = ahash::AHashMap<String, usize>;

/// The restored rows of `first` that the OCR text does not hold.
///
/// The OCR rows at the `removed` line numbers leave the page, so their words are not counted. A
/// word the layer holds in a row that is not restored is held there, so the OCR copy of it belongs
/// to that row. A row that is written stays byte for byte. An OCR line that a case-only copy fills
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
    let mut run = OcrWords::new(&kept_ocr);
    let restored = word_counts(first.lines.lines());
    for (word, held) in word_counts(first.source_layer.lines()) {
        let elsewhere = held.saturating_sub(restored.get(&word).copied().unwrap_or(0));
        if let Some(left) = budget.get_mut(&word) {
            *left = left.saturating_sub(elsewhere);
        }
    }
    let lines = written_lines(&first.lines, &first.row_regions, &mut budget, &mut run);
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
        row_regions: Vec::new(),
    }
}

fn written_lines(lines: &str, regions: &[Option<Vec<usize>>], budget: &mut Budget, run: &mut OcrWords) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut changed = false;
    for (at, row) in lines.split('\n').enumerate() {
        let need = word_counts(std::iter::once(row));
        let held = !need.is_empty()
            && need
                .iter()
                .all(|(key, count)| budget.get(key).is_some_and(|left| left >= count));
        let region = regions.get(at).and_then(|region| region.as_deref());
        let copy = if held { run.take(row, region) } else { None };
        let Some(copy) = copy else {
            out.push(row);
            continue;
        };
        for (key, count) in &need {
            if let Some(left) = budget.get_mut(key) {
                *left -= count;
            }
        }
        match copy {
            Copy::Exact => changed = true,
            Copy::CaseOnly => out.push(row),
        }
    }
    if !changed {
        return lines.to_string();
    }
    let mut collapsed: Vec<&str> = Vec::new();
    for row in out {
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

/// How the OCR text holds a restored row: with its case, or only once case is ignored. ~keep
enum Copy {
    Exact,
    CaseOnly,
}

/// One word of the kept OCR text: with its case, folded, and the line it stands on. ~keep
struct Token {
    exact: String,
    folded: String,
    line: usize,
}

/// The words of the kept OCR text in reading order, and which of them a dropped or misread row has
/// used. `filled` holds the lines that case-only copies fill whole. ~keep
struct OcrWords {
    words: Vec<Token>,
    used: Vec<bool>,
    filled: Vec<usize>,
}

impl OcrWords {
    fn new(lines: &[(usize, &str)]) -> Self {
        // A blank line is a barrier: it holds an empty word, which no row has. ~keep
        let words: Vec<Token> = lines
            .iter()
            .flat_map(|&(line, text)| {
                let barrier = text.trim().is_empty().then(|| Token {
                    exact: String::new(),
                    folded: String::new(),
                    line,
                });
                let tokens = text.split_whitespace().filter_map(exact_word).map(move |exact| Token {
                    folded: exact.to_lowercase(),
                    exact,
                    line,
                });
                tokens.chain(barrier)
            })
            .collect();
        let used = vec![false; words.len()];
        Self {
            words,
            used,
            filled: Vec::new(),
        }
    }

    /// Marks the first unused run of the words of `row`, in its order, as used: a run with the case
    /// of the row first, else a run that differs only in case. A run lies on the lines of `region`,
    /// or on any line when it is `None`. Returns `None` and marks nothing when the OCR text holds
    /// neither. ~keep
    fn take(&mut self, row: &str, region: Option<&[usize]>) -> Option<Copy> {
        let need: Vec<String> = row.split_whitespace().filter_map(exact_word).collect();
        if need.is_empty() || need.len() > self.words.len() {
            return None;
        }
        let folded: Vec<String> = need.iter().map(|word| word.to_lowercase()).collect();
        let inside: Option<ahash::AHashSet<usize>> = region.map(|lines| lines.iter().copied().collect());
        let find = |matches: &dyn Fn(&Token, usize) -> bool| {
            (0..=self.words.len() - need.len()).find(|&at| {
                !self.used[at..at + need.len()].contains(&true)
                    && self.words[at..at + need.len()]
                        .iter()
                        .enumerate()
                        .all(|(offset, token)| {
                            inside.as_ref().is_none_or(|lines| lines.contains(&token.line)) && matches(token, offset)
                        })
            })
        };
        let (start, copy) = match find(&|token, offset| token.exact == need[offset]) {
            Some(start) => (start, Copy::Exact),
            None => (find(&|token, offset| token.folded == folded[offset])?, Copy::CaseOnly),
        };
        let run = start..start + need.len();
        self.used[run.clone()].fill(true);
        if matches!(copy, Copy::CaseOnly) {
            self.fill_lines(run);
        }
        Some(copy)
    }

    /// Notes each line whose every word lies in `run`. ~keep
    fn fill_lines(&mut self, run: std::ops::Range<usize>) {
        let mut lines: Vec<usize> = self.words[run.clone()].iter().map(|token| token.line).collect();
        lines.dedup();
        for line in lines {
            let whole = self
                .words
                .iter()
                .enumerate()
                .filter(|(_, token)| token.line == line)
                .all(|(at, _)| run.contains(&at));
            if whole {
                self.filled.push(line);
            }
        }
    }
}

fn word_counts<'a>(lines: impl Iterator<Item = &'a str>) -> Budget {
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

/// The token without clause punctuation, with its case. ~keep
fn exact_word(token: &str) -> Option<String> {
    let trimmed = token.trim_matches(CLAUSE_PUNCTUATION);
    trimmed.chars().any(char::is_alphanumeric).then(|| trimmed.to_string())
}
