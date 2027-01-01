//! The lines of a page read by OCR that one of its printed tables already holds.
//!
//! The check of a whole paragraph keeps a block that joins the lines of a table with other text, so
//! the table and its lines both print. Here each line of such a block is asked alone. A line in
//! doubt stays: a repeated line is harmless where a lost one is not.
//!
//! That check asks a line for whole cells, so it also keeps a block whose lines each hold a part of a
//! cell: the two lines of the title `Start time`. Here such a block leaves as a whole. ~keep

use super::{
    LineEnd, PdfParagraph, TableTokenCoverage, TokenCounts, paragraph_effective_text, paragraph_is_covered_by_box,
    paragraph_line_texts, paragraph_lines_are_covered_by_box, positioned_line_rect, table_carries_tokens,
    table_word_tokens,
};
use crate::extraction::value_signs::{sign_of, value_signs};
use crate::pdf::structure::pipeline::{HyphenWitnesses, is_wrap_hyphen};
use crate::types::Table;
use std::collections::{HashMap, HashSet};

#[path = "ocr_table_lines/layout_ownership.rs"]
mod layout_ownership;

pub(super) struct WithoutPrintedLines {
    pub(super) paragraphs: Vec<PdfParagraph>,
    pub(super) layout_owners: HashMap<usize, HashSet<usize>>,
}

/// `paragraphs` without the lines that `tables` print, or `None` when every line stays. The indices
/// do not move: a paragraph that loses all its lines is added to `gone`. The words of a paragraph in
/// `gone` count as copies of a line, so its twin elsewhere on the page does not leave as well.
pub(super) fn without_printed_lines(
    paragraphs: &[PdfParagraph],
    tables: &[(&Table, TableTokenCoverage)],
    hyphen_witnesses: &HyphenWitnesses,
    gone: &mut HashSet<usize>,
) -> Option<WithoutPrintedLines> {
    if tables.iter().all(|(table, _)| {
        table.ocr_read.backend_read().is_none()
            && table
                .ocr_read
                .layout_words()
                .is_none_or(|rows| rows.iter().all(Vec::is_empty))
    }) {
        return None;
    }
    let texts: Vec<Vec<String>> = paragraphs
        .iter()
        .map(|paragraph| {
            let text = paragraph_effective_text(paragraph, hyphen_witnesses);
            paragraph_line_texts(paragraph, &text, hyphen_witnesses)
        })
        .collect();
    trace_hidden_line_ownership("input", paragraphs, &texts, gone, &HashSet::new());
    // A caption prints below the paragraph it belongs to, so both keep their lines. A paragraph with a
    // line that ends hard prints as several elements, and the lines left are in them already. ~keep
    let captioned: HashSet<usize> = paragraphs.iter().filter_map(|p| p.caption_for).collect();
    let is_fixed = |index: usize| {
        let paragraph = &paragraphs[index];
        paragraph.caption_for.is_some()
            || captioned.contains(&index)
            || paragraph.lines.is_empty()
            || paragraph.lines.iter().any(|line| line.end == LineEnd::Hard)
    };
    let gone_before = gone.len();
    for (table, _) in tables {
        let Some(bbox) = table.bounding_box.filter(|_| table.ocr_read.backend_read().is_some()) else {
            continue;
        };
        // A block with one line outside the box stays, and a block that the other check took pays first. ~keep
        let is_inside = |index: usize| {
            paragraph_is_covered_by_box(&paragraphs[index], bbox)
                && paragraph_lines_are_covered_by_box(&paragraphs[index], bbox)
        };
        let mut cells = UnusedCells::new(table);
        for (index, paragraph) in paragraphs.iter().enumerate() {
            if gone.contains(&index) && paragraph_is_covered_by_box(paragraph, bbox) {
                cells.pay_for(&texts[index]);
            }
        }
        for (index, lines) in texts.iter().enumerate() {
            if !gone.contains(&index) && !is_fixed(index) && is_inside(index) && cells.take(lines) {
                gone.insert(index);
            }
        }
    }
    trace_hidden_line_ownership("whole-paragraph-removal", paragraphs, &texts, gone, &HashSet::new());
    let blocks_left = gone.len() > gone_before;
    let mut open: Vec<PageLine> = Vec::new();
    for index in (0..paragraphs.len()).filter(|index| !gone.contains(index)) {
        let fixed = is_fixed(index);
        open.extend(texts[index].iter().enumerate().map(|(line, text)| {
            PageLine {
                paragraph: index,
                line,
                fixed,
                items: items_of(std::slice::from_ref(text))
                    .into_iter()
                    .map(|(_, item)| item)
                    .collect(),
                tokens: sorted_tokens(text),
                letters: letters_of(text),
                dashed: dashed_words(std::slice::from_ref(text))
                    .into_iter()
                    .map(|(_, word)| word)
                    .collect(),
            }
        }));
    }
    let mut printed = HashSet::new();
    for (table, coverage) in tables {
        if table.ocr_read.backend_read().is_none() {
            continue;
        }
        // OCR can read a sign in one copy of a line only, so a block counts by its words alone. ~keep
        let blocks: Vec<&[String]> = gone
            .iter()
            .map(|&index| texts[index].as_slice())
            .filter(|lines| table_carries_tokens(table_word_tokens(&lines.join(" ")), &coverage.table))
            .collect();
        let taken = lines_printed_by(table, &open, &blocks);
        open.retain(|line| !taken.contains(&(line.paragraph, line.line)));
        printed.extend(taken);
    }
    trace_hidden_line_ownership("stock-line-removal", paragraphs, &texts, gone, &printed);
    let layout_printed = layout_ownership::printed_lines(paragraphs, tables, &texts, |(paragraph, line)| {
        is_fixed(paragraph) || gone.contains(&paragraph) || printed.contains(&(paragraph, line))
    });
    let mut layout_owners = HashMap::<_, HashSet<_>>::new();
    for ((paragraph, line), table) in layout_printed {
        printed.insert((paragraph, line));
        layout_owners.entry(paragraph).or_default().insert(table);
    }
    trace_hidden_line_ownership("layout-line-removal", paragraphs, &texts, gone, &printed);
    if printed.is_empty() && !blocks_left {
        trace_hidden_line_ownership("unchanged-return", paragraphs, &texts, gone, &printed);
        return None;
    }
    let mut kept_paragraphs = paragraphs.to_vec();
    for (index, paragraph) in kept_paragraphs.iter_mut().enumerate() {
        let kept: Vec<usize> = (0..paragraph.lines.len())
            .filter(|line| !printed.contains(&(index, *line)))
            .collect();
        if kept.is_empty() && !paragraph.lines.is_empty() {
            gone.insert(index);
        } else if kept.len() < paragraph.lines.len() {
            keep_lines(paragraph, &texts[index], &kept);
        }
    }
    trace_hidden_line_ownership("final-kept-paragraphs", paragraphs, &texts, gone, &printed);
    Some(WithoutPrintedLines {
        paragraphs: kept_paragraphs,
        layout_owners,
    })
}

fn trace_hidden_line_ownership(
    stage: &str,
    paragraphs: &[PdfParagraph],
    texts: &[Vec<String>],
    gone: &HashSet<usize>,
    printed: &HashSet<(usize, usize)>,
) {
    if std::env::var_os("XBERG_PROOF_5750_TRACE").as_deref() != Some(std::ffi::OsStr::new("1")) {
        return;
    }

    let mut trace = HiddenLineTrace::default();
    for (paragraph_index, paragraph) in paragraphs.iter().enumerate() {
        for (line_index, line) in paragraph.lines.iter().enumerate() {
            let id = format!("{paragraph_index}:{line_index}");
            let target = texts
                .get(paragraph_index)
                .and_then(|lines| lines.get(line_index))
                .is_some_and(|text| is_normalized_north_gate(text));
            let rect = positioned_line_rect(line).map(|(_, bottom, _, top)| (bottom, top));
            trace.record(
                id,
                rect,
                target,
                gone.contains(&paragraph_index),
                printed.contains(&(paragraph_index, line_index)),
            );
        }
    }
    trace.emit(stage);
}

#[derive(Default)]
struct HiddenLineTrace {
    total: usize,
    upper: Vec<String>,
    lower: Vec<String>,
    gone_upper: Vec<String>,
    gone_lower: Vec<String>,
    printed_upper: Vec<String>,
    printed_lower: Vec<String>,
    kept_upper: Vec<String>,
    kept_lower: Vec<String>,
    target: Vec<String>,
    target_upper: Vec<String>,
    target_lower: Vec<String>,
    target_gone: Vec<String>,
    target_printed: Vec<String>,
    target_kept: Vec<String>,
}

impl HiddenLineTrace {
    fn record(&mut self, id: String, rect: Option<(f32, f32)>, target: bool, gone: bool, printed: bool) {
        self.total += 1;
        if target {
            self.target.push(id.clone());
            match (gone, printed) {
                (true, _) => self.target_gone.push(id.clone()),
                (false, true) => self.target_printed.push(id.clone()),
                (false, false) => self.target_kept.push(id.clone()),
            }
        }
        let Some((bottom, top)) = rect else {
            return;
        };
        if top > 700.0 {
            self.upper.push(id.clone());
            if target {
                self.target_upper.push(id.clone());
            }
            self.record_status(&id, gone, printed, true);
        }
        if bottom < 60.0 {
            self.lower.push(id.clone());
            if target {
                self.target_lower.push(id.clone());
            }
            self.record_status(&id, gone, printed, false);
        }
    }

    fn record_status(&mut self, id: &str, gone: bool, printed: bool, upper: bool) {
        let (gone_ids, printed_ids, kept_ids) = if upper {
            (&mut self.gone_upper, &mut self.printed_upper, &mut self.kept_upper)
        } else {
            (&mut self.gone_lower, &mut self.printed_lower, &mut self.kept_lower)
        };
        if gone {
            gone_ids.push(id.to_string());
        }
        if printed {
            printed_ids.push(id.to_string());
        } else if !gone {
            kept_ids.push(id.to_string());
        }
    }

    fn emit(self, stage: &str) {
        eprintln!(
            "XBERG5750_TRACE stage={stage} lines={} upper={} lower={} gone_upper={} gone_lower={} printed_upper={} printed_lower={} kept_upper={} kept_lower={} target={} target_upper={} target_lower={} target_gone={} target_printed={} target_kept={}",
            self.total,
            self.upper.join(","),
            self.lower.join(","),
            self.gone_upper.join(","),
            self.gone_lower.join(","),
            self.printed_upper.join(","),
            self.printed_lower.join(","),
            self.kept_upper.join(","),
            self.kept_lower.join(","),
            self.target.join(","),
            self.target_upper.join(","),
            self.target_lower.join(","),
            self.target_gone.join(","),
            self.target_printed.join(","),
            self.target_kept.join(","),
        );
    }
}

fn is_normalized_north_gate(text: &str) -> bool {
    let mut words = text.split_whitespace();
    words.next().is_some_and(|word| word.eq_ignore_ascii_case("north"))
        && words.next().is_some_and(|word| word.eq_ignore_ascii_case("gate"))
        && words.next().is_none()
}

/// The words, the numbers with their signs and the lone signs of `text`, in order.
pub(super) fn items_in_order(text: &str) -> Vec<String> {
    let items = items_of(&[text.to_string()]);
    items.into_iter().map(|(_, item)| item).collect()
}

/// The lines that OCR read in the box of `table`, without those that hold a word or a number that OCR read there
/// more often than the table prints it. A table that dropped a title still prints its words in a longer cell, but
/// OCR read them once more. ~keep
pub(super) fn printed_read_lines(table: &Table) -> HashSet<Vec<String>> {
    let Some(read) = table.ocr_read.backend_read() else {
        return HashSet::new();
    };
    let lines: Vec<Vec<String>> = read.inside.iter().map(|line| items_in_order(line)).collect();
    let strays: Vec<String> = read.strays.iter().flat_map(|word| items_in_order(word)).collect();
    let in_box = count_both_forms(lines.iter().flatten().chain(&strays));
    // Each cell alone: in a whole row, a sign at the end of a cell goes to the number of the next one. ~keep
    let cells: Vec<String> = table
        .cells
        .iter()
        .flatten()
        .flat_map(|cell| items_in_order(cell))
        .collect();
    let in_table = count_both_forms(&cells);
    let is_printed = |line: &Vec<String>| {
        let items = count_both_forms(line);
        !line.is_empty() && items.keys().all(|item| in_table.get(item) >= in_box.get(item))
    };
    lines.into_iter().filter(is_printed).collect()
}

/// The cells of a table that stand for no block of the page yet.
struct UnusedCells {
    /// The words of each cell as they print, in order of the alphabet, row by row. ~keep
    rows: Vec<Vec<Vec<String>>>,
    /// The rows that print a word, so that a line asks only these. ~keep
    rows_with: HashMap<String, Vec<usize>>,
    /// The cells that hold a word, with or without signs. ~keep
    cells_with: HashMap<String, Vec<(usize, usize)>>,
    /// The most words of one row. ~keep
    longest: usize,
    used: HashSet<(usize, usize)>,
}

impl UnusedCells {
    fn new(table: &Table) -> Self {
        let mut rows = Vec::with_capacity(table.cells.len());
        let mut rows_with: HashMap<String, Vec<usize>> = HashMap::new();
        let mut cells_with: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
        for (row, cells) in table.cells.iter().enumerate() {
            let mut cells: Vec<&String> = cells.iter().collect();
            // A cell that holds the words of another one is asked first. ~keep
            cells.sort_by_key(|cell| std::cmp::Reverse(cell.split_whitespace().count()));
            for (at, cell) in cells.iter().enumerate() {
                for word in table_word_tokens(cell) {
                    cells_with.entry(word).or_default().push((row, at));
                }
            }
            let cells: Vec<Vec<String>> = cells.into_iter().map(|cell| words_as_printed(&[cell])).collect();
            for word in cells.iter().flatten().collect::<HashSet<_>>() {
                rows_with.entry(word.clone()).or_default().push(row);
            }
            rows.push(cells);
        }
        Self {
            longest: rows.iter().map(|row| row.iter().map(Vec::len).sum()).max().unwrap_or(0),
            rows,
            rows_with,
            cells_with,
            used: HashSet::new(),
        }
    }

    /// Whether the lines are whole cells: each line, or a few lines that follow each other, is all words of one
    /// or more cells of one row and nothing else. Only then the cells are used. A word counts as it prints, with
    /// its signs, so `6:00` is no part of `14:00`. Each word that leaves has its own print in the table, and a
    /// title that is a part of a cell stays.
    fn take(&mut self, lines: &[String]) -> bool {
        let mut taken = HashSet::new();
        let mut from = 0;
        while from < lines.len() {
            let ends = from + 1..=lines.len();
            let groups = ends.map(|end| (end, words_as_printed(&lines[from..end])));
            let mut fitting = groups.take_while(|(_, words)| !words.is_empty() && words.len() <= self.longest);
            let Some((end, cells)) = fitting.find_map(|(end, words)| Some((end, self.whole_cells(&words, &taken)?)))
            else {
                return false;
            };
            taken.extend(cells);
            from = end;
        }
        self.used.extend(taken);
        true
    }

    /// The cells of one row that hold `words` and nothing else.
    fn whole_cells(&self, words: &[String], taken: &HashSet<(usize, usize)>) -> Option<Vec<(usize, usize)>> {
        self.rows_with.get(words.first()?)?.iter().find_map(|&row| {
            let mut open = count(words.iter().cloned());
            let mut cells = Vec::new();
            for (at, cell) in self.rows[row].iter().enumerate() {
                let place = (row, at);
                if cell.is_empty() || self.used.contains(&place) || taken.contains(&place) {
                    continue;
                }
                let needs = count(cell.iter().cloned());
                if needs.iter().all(|(word, count)| open.get(word) >= Some(count)) {
                    for (word, count) in needs {
                        *open.entry(word).or_insert(0) -= count;
                    }
                    cells.push(place);
                }
            }
            open.values().all(|&count| count == 0).then_some(cells)
        })
    }

    /// The check of a whole paragraph took the block `lines`. When it is not whole cells, no cell that shares a
    /// word with it stands for another block.
    fn pay_for(&mut self, lines: &[String]) {
        if !self.take(lines) {
            let words = lines.iter().flat_map(|line| table_word_tokens(line));
            let shared = words.filter_map(|word| self.cells_with.get(&word)).flatten();
            self.used.extend(shared);
        }
    }
}

/// The words of `texts` as they print, in order of the alphabet.
fn words_as_printed(texts: &[impl AsRef<str>]) -> Vec<String> {
    let words = texts.iter().flat_map(|text| text.as_ref().split_whitespace());
    let mut words: Vec<String> = words.map(str::to_string).collect();
    words.sort_unstable();
    words
}

/// One line that the page still prints as text.
struct PageLine {
    paragraph: usize,
    line: usize,
    /// Whether the line must stay.
    fixed: bool,
    /// The words, the numbers with their signs and the lone signs of the line, in order.
    items: Vec<String>,
    /// The words alone, in order of the alphabet. A sign is no word.
    tokens: Vec<String>,
    letters: String,
    /// The words and the dashes of the line, in order.
    dashed: Vec<String>,
}

/// A hyphen, a minus or a dash of any length.
fn is_dash(character: char) -> bool {
    sign_of(character) == Some('-') || ('\u{2010}'..='\u{2015}').contains(&character)
}

/// The words and the dashes of a row, in order, each with its cell. A line is a row of one cell. A dash can
/// stand for an empty value, for a range or between two values. A run of dashes is one dash, and a hyphen
/// after a letter is part of the word. ~keep
fn dashed_words(cells: &[String]) -> Vec<(usize, String)> {
    let mut words = Vec::new();
    for (cell, text) in cells.iter().enumerate() {
        let mut rest = text.as_str();
        while let Some(at) = rest.find(is_dash) {
            let (before, dash) = rest.split_at(at);
            let after = dash.trim_start_matches(is_dash);
            let mut run = dash[..dash.len() - after.len()].chars();
            let is_hyphen = run.next().is_some_and(is_wrap_hyphen) && run.next().is_none();
            words.extend(table_word_tokens(before).into_iter().map(|word| (cell, word)));
            if !(is_hyphen && before.ends_with(char::is_alphabetic)) {
                words.push((cell, "-".to_string()));
            }
            rest = after;
        }
        words.extend(table_word_tokens(rest).into_iter().map(|word| (cell, word)));
    }
    words
}

/// Whether every place of the table that holds the words of `line` has its dashes too, at the same places in
/// the order. A place is one row, or whole neighbouring rows. `rows` and `dashed` are the same rows. ~keep
fn rows_hold_the_dashes(line: &PageLine, rows: &[Vec<(usize, String)>], dashed: &[Vec<(usize, String)>]) -> bool {
    if line.dashed.len() == line.tokens.len() {
        return true;
    }
    let one_row = (0..rows.len()).filter(|&at| places_in(&line.items, &rows[at]).is_some());
    let mut places = one_row.map(|at| at..at + 1).chain(whole_rows(&line.items, rows));
    places.all(|place| places_in(&line.dashed, &dashed[place].concat()).is_some())
}

/// The words of `line` in one string, so that `T O T A L` equals `TOTAL`.
fn letters_of(line: &str) -> String {
    table_word_tokens(line).concat()
}

/// The words of `line` without their order and without signs.
fn sorted_tokens(line: &str) -> Vec<String> {
    let mut tokens = table_word_tokens(line);
    tokens.sort_unstable();
    tokens
}

/// The words, the numbers with their signs and the lone signs of a row, in order, each with its cell. A line
/// is a row of one cell. `%`, a money sign and the minus of `5-` belong to the number before them, any other
/// sign to the number after it, and a money sign between two numbers to both.
fn items_of(cells: &[String]) -> Vec<(usize, String)> {
    let text = cells.join(" ");
    let mut cuts: Vec<(usize, Option<char>)> = value_signs(&text).map(|(index, sign)| (index, Some(sign))).collect();
    // `(5)` and `5-` can stand for minus five, so both marks count as signs here. ~keep
    cuts.extend(text.char_indices().filter_map(|(index, character)| {
        let after = &text[index + character.len_utf8()..];
        let starts_value = |next: char| next.is_ascii_digit() || ".$€£¥".contains(next);
        let is_mark = character == '(' && after.trim_start().starts_with(starts_value)
            || sign_of(character) == Some('-')
                && text[..index].ends_with(|last: char| last.is_ascii_digit())
                && !after.starts_with(char::is_alphanumeric);
        is_mark.then_some((index, sign_of(character).or(Some(character))))
    }));
    let ends = cells.iter().scan(0, |end, cell| {
        *end += cell.len() + 1;
        Some((*end - 1, None))
    });
    cuts.extend(ends);
    cuts.sort_unstable();
    let is_number = |item: &str| without_signs(item).starts_with(|first: char| first.is_ascii_digit());
    let mut items: Vec<(usize, String)> = Vec::new();
    // The signs that wait for a number, each with whether the number before has it as well. ~keep
    let mut waiting: Vec<(char, bool)> = Vec::new();
    let (mut cell, mut from) = (0, 0);
    for (at, sign) in cuts {
        for word in table_word_tokens(&text[from..at]) {
            if is_number(&word) {
                let signs: String = waiting.drain(..).map(|(sign, _)| sign).collect();
                items.push((cell, signs + &word));
            } else {
                items.extend(
                    waiting
                        .drain(..)
                        .filter(|(_, has)| !has)
                        .map(|(sign, _)| (cell, sign.to_string())),
                );
                items.push((cell, word));
            }
        }
        from = at + text[at..].chars().next().map_or(0, char::len_utf8);
        let Some(sign) = sign else {
            cell += 1;
            continue;
        };
        let is_money = "$€£¥¢".contains(sign);
        let is_after =
            is_money || sign == '%' || sign == '-' && text[..at].ends_with(|last: char| last.is_ascii_digit());
        let before = items
            .last_mut()
            .filter(|(_, item)| is_after && waiting.is_empty() && is_number(item));
        let has = before.is_some();
        if let Some((_, item)) = before {
            item.push(sign);
        }
        if is_money || !has {
            waiting.push((sign, has));
        }
    }
    items.extend(
        waiting
            .into_iter()
            .filter(|(_, has)| !has)
            .map(|(sign, _)| (cell, sign.to_string())),
    );
    items
}

/// The number of an item without its signs, or nothing for a lone sign.
fn without_signs(item: &str) -> &str {
    item.trim_matches(|character: char| !character.is_alphanumeric())
}

/// How often each of `items` occurs.
fn count(items: impl IntoIterator<Item = String>) -> TokenCounts {
    let mut counts = TokenCounts::new();
    for item in items {
        *counts.entry(item).or_insert(0) += 1;
    }
    counts
}

/// How often each of `items` occurs, where a number with a sign is also the number without it.
fn count_both_forms<'a>(items: impl IntoIterator<Item = &'a String>) -> TokenCounts {
    count(items.into_iter().flat_map(|item| {
        let bare = Some(without_signs(item)).filter(|bare| !bare.is_empty() && bare != item);
        [Some(item.clone()), bare.map(str::to_string)].into_iter().flatten()
    }))
}

/// The `(paragraph, line)` of each line of `open` that `table` prints.
///
/// A line leaves only when the output still holds, for each time that its words stand on the page,
/// one copy with every sign. `blocks` are the lines of each block that the table already took.
///
/// The lines of an OCR paragraph are spread evenly over its box, so no box on the page is evidence:
/// neither the box of a line, nor the box of a paragraph that is built again from such lines. The
/// place of a line comes from the read of the page that found the table. ~keep
fn lines_printed_by(table: &Table, open: &[PageLine], blocks: &[&[String]]) -> HashSet<(usize, usize)> {
    let Some(read) = table.ocr_read.backend_read().filter(|_| table.bounding_box.is_some()) else {
        return HashSet::new();
    };
    let items = |lines: &[String]| -> Vec<String> { items_of(lines).into_iter().map(|(_, item)| item).collect() };
    let in_read_box: Vec<Vec<String>> = read
        .inside
        .iter()
        .map(|line| items(std::slice::from_ref(line)))
        .collect();
    let strays: Vec<String> = read
        .strays
        .iter()
        .flat_map(|line| items(std::slice::from_ref(line)))
        .collect();
    let in_box = count_both_forms(in_read_box.iter().flatten().chain(&strays));
    let cells = table.cells.iter().map(|row| (items_of(row), dashed_words(row)));
    let (mut rows, dashed): (Vec<_>, Vec<_>) = cells.filter(|(items, _)| !items.is_empty()).unzip();
    let in_table = count_both_forms(rows.iter().flatten().map(|(_, item)| item));
    let in_blocks: Vec<String> = blocks.iter().flat_map(|lines| items(lines)).collect();
    // OCR can read a sign that the page line lacks, so a line outside is known by its words alone. ~keep
    let outside: HashSet<Vec<String>> = read.outside.iter().map(|line| sorted_tokens(line)).collect();
    let beside: HashSet<String> = read.outside.iter().map(|line| letters_of(line)).collect();
    // The page can join a word that wraps, so its line can hold letters of two lines of the read. ~keep
    let wrapped: Vec<String> = read
        .outside
        .windows(2)
        .filter(|pair| pair[0].ends_with(is_wrap_hyphen))
        .map(|pair| letters_of(&pair[0]) + &letters_of(&pair[1]))
        .collect();
    // OCR can miss a line beside the table that repeats words of it, and the page can print that line
    // from the text layer. The read then has these words in the box only, so a line leaves only beside
    // another line of the read in its block, and a line of one word only between two of them. A line
    // of which OCR missed a sign is still a line of the read. ~keep
    let read_inside: HashSet<Vec<String>> = read.inside.iter().map(|line| sorted_tokens(line)).collect();
    let in_read: HashSet<(usize, usize)> = open
        .iter()
        .filter(|line| read_inside.contains(&line.tokens))
        .map(|line| (line.paragraph, line.line))
        .collect();
    let beside_the_read = |line: &PageLine| {
        let has = |at: Option<usize>| at.is_some_and(|at| in_read.contains(&(line.paragraph, at)));
        let (before, after) = (has(line.line.checked_sub(1)), has(line.line.checked_add(1)));
        if line.tokens.len() == 1 {
            before && after
        } else {
            before || after
        }
    };
    // The table can lack a word or a sign that the read has in its box, and the read can lack a line or
    // a sign of the page. Then a line can be the only print: a table that prints `21.0` for `< 21.0` does
    // not hold the line. No line with the same words leaves then, because its copy can be gone with a
    // whole block. The breaks and the order of a block say nothing, so it counts as all copies that its
    // words can make. ~keep
    let with_signs = Copies::new(open.iter().map(|line| sorted(&line.items)), &in_read_box, &in_blocks);
    let bare = |items: &[String]| -> Vec<String> {
        let bare = items.iter().map(|item| without_signs(item).to_string());
        bare.filter(|item| !item.is_empty()).collect()
    };
    let bare_inside: Vec<Vec<String>> = in_read_box.iter().map(|items| bare(items)).collect();
    let without = Copies::new(
        open.iter().map(|line| line.tokens.clone()),
        &bare_inside,
        &bare(&in_blocks),
    );
    let in_doubt: HashSet<&[String]> = open
        .iter()
        .filter(|line| {
            with_signs.miss_one(&sorted(&line.items))
                || without.miss_one(&line.tokens)
                || count_both_forms(&line.items)
                    .keys()
                    .any(|item| in_table.get(item) < in_box.get(item))
        })
        .map(|line| line.tokens.as_slice())
        .collect();
    let mut asked: Vec<&PageLine> = open
        .iter()
        .filter(|line| {
            !line.fixed
                && !line.tokens.is_empty()
                && !outside.contains(&line.tokens)
                && !beside.contains(&line.letters)
                && !wrapped.iter().any(|letters| letters.contains(&line.letters))
                && !in_doubt.contains(line.tokens.as_slice())
                && beside_the_read(line)
                && rows_hold_the_dashes(line, &rows, &dashed)
        })
        .collect();
    // A line of one row pays before a line of several rows, and a long line before a short one. ~keep
    asked.sort_by_cached_key(|line| {
        (
            !rows.iter().any(|row| places_in(&line.items, row).is_some()),
            std::cmp::Reverse(line.tokens.len()),
        )
    });
    asked
        .into_iter()
        .filter(|line| take(&line.items, &mut rows))
        .map(|line| (line.paragraph, line.line))
        .collect()
}

/// `items` in order of the alphabet, so that two lines with the same items are equal.
fn sorted(items: &[String]) -> Vec<String> {
    let mut items = items.to_vec();
    items.sort_unstable();
    items
}

/// The copies of each line on the page and in the read of the table. A lookup, because a page can hold
/// thousands of lines.
struct Copies {
    open: HashMap<Vec<String>, usize>,
    inside: HashMap<Vec<String>, usize>,
    in_blocks: TokenCounts,
}

impl Copies {
    fn new(open: impl Iterator<Item = Vec<String>>, inside: &[Vec<String>], in_blocks: &[String]) -> Self {
        let count_lines = |lines: &mut dyn Iterator<Item = Vec<String>>| {
            let mut counts = HashMap::new();
            lines.for_each(|line| *counts.entry(line).or_insert(0) += 1);
            counts
        };
        Self {
            open: count_lines(&mut { open }),
            inside: count_lines(&mut inside.iter().map(|line| sorted(line))),
            in_blocks: count(in_blocks.iter().cloned()),
        }
    }

    /// Whether the page can have the line of these sorted items more often than the read has it inside.
    fn miss_one(&self, line: &[String]) -> bool {
        let of = |counts: &HashMap<Vec<String>, usize>| counts.get(line).copied().unwrap_or(0);
        let items = count(line.iter().cloned());
        let made = items
            .iter()
            .map(|(item, count)| self.in_blocks.get(item).unwrap_or(&0) / count);
        of(&self.open) + made.min().unwrap_or(0) > of(&self.inside)
    }
}

/// The places of `line` in `row`: its items in their order. Inside a cell they stand next to each other,
/// so a title cell of two lines holds both, and a cell that puts a word into a line does not hold it.
fn places_in(line: &[String], row: &[(usize, String)]) -> Option<Vec<usize>> {
    let follows = |place: usize, next: usize| next == place + 1 || next > place && row[next].0 != row[place].0;
    // The places where the rest of the line can start, from its last item to its first. ~keep
    let mut starts: Vec<Vec<usize>> = Vec::with_capacity(line.len());
    for item in line.iter().rev() {
        let next = starts.last();
        let goes_on = |place: usize| next.is_none_or(|next| next.iter().any(|&next| follows(place, next)));
        let found: Vec<usize> = (0..row.len()).filter(|&at| row[at].1 == *item && goes_on(at)).collect();
        if found.is_empty() {
            return None;
        }
        starts.push(found);
    }
    let mut places: Vec<usize> = Vec::with_capacity(line.len());
    for found in starts.iter().rev() {
        let last = places.last().copied();
        places.push(*found.iter().find(|&&at| last.is_none_or(|last| follows(last, at)))?);
    }
    Some(places)
}

/// Whether one row still holds `line`, or whole neighbouring rows are the line. What the line takes is
/// used up: an item that is taken is empty.
fn take(line: &[String], rows: &mut [Vec<(usize, String)>]) -> bool {
    if let Some((row, places)) = rows
        .iter_mut()
        .find_map(|row| places_in(line, row).map(|places| (row, places)))
    {
        places.into_iter().for_each(|place| row[place].1.clear());
        return true;
    }
    let Some(place) = whole_rows(line, rows).next() else {
        return false;
    };
    rows[place].iter_mut().flatten().for_each(|(_, item)| item.clear());
    true
}

/// The neighbouring rows that are the whole of `line`, for each row where they can start.
fn whole_rows(line: &[String], rows: &[Vec<(usize, String)>]) -> impl Iterator<Item = std::ops::Range<usize>> {
    (0..rows.len()).filter_map(move |start| {
        let mut held = 0;
        for (end, row) in rows.iter().enumerate().skip(start) {
            let items = row.iter().map(|(_, item)| item);
            if !line[held..].iter().take(row.len()).eq(items) {
                break;
            }
            held += row.len();
            if held == line.len() {
                return Some(start..end + 1);
            }
        }
        None
    })
}

/// Where each of `lines` starts in `text`, or `None` when `text` is not these lines with one byte between them.
fn line_starts(text: &str, lines: &[String]) -> Option<Vec<usize>> {
    let mut next = 0;
    let mut starts = Vec::with_capacity(lines.len());
    for line in lines {
        let end = next + line.len();
        if text.get(next..end) != Some(line.as_str()) {
            return None;
        }
        starts.push(next);
        next = end + 1;
    }
    (next == text.len() + 1).then_some(starts)
}

/// Leave only the lines `kept` of `paragraph`, whose lines read as `texts`.
fn keep_lines(paragraph: &mut PdfParagraph, texts: &[String], kept: &[usize]) {
    let spans = std::mem::take(&mut paragraph.ocr_source_spans);
    if let Some(starts) = line_starts(&paragraph.text, texts) {
        let mut offset = 0;
        for &line in kept {
            let (start, end) = (starts[line], starts[line] + texts[line].len());
            for span in &spans {
                if span.destination >= start && span.destination + span.source.len() <= end {
                    let mut span = span.clone();
                    span.destination = span.destination - start + offset;
                    paragraph.ocr_source_spans.push(span);
                }
            }
            offset += texts[line].len() + 1;
        }
    }
    if !paragraph.text.is_empty() {
        paragraph.text = kept
            .iter()
            .map(|&line| texts[line].as_str())
            .collect::<Vec<_>>()
            .join("\n");
    }
    paragraph.lines = kept.iter().map(|&line| paragraph.lines[line].clone()).collect();
    paragraph.block_bbox = paragraph
        .lines
        .iter()
        .filter_map(positioned_line_rect)
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)));
    paragraph.word_count = PdfParagraph::compute_word_count(&paragraph.text, &paragraph.lines);
}
