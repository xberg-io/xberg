//! The lines of a page read by OCR that one of its printed tables already holds.
//!
//! The check of a whole paragraph keeps a block that joins the lines of a table with other text, so
//! the table and its lines both print. Here each line of such a block is asked alone. A line in
//! doubt stays: a repeated line is harmless where a lost one is not. ~keep

use super::{
    PdfParagraph, TableTokenCoverage, TokenCounts, paragraph_effective_text, paragraph_line_texts,
    positioned_line_rect, table_coverage_tokens, token_counts, token_counts_within,
};
use crate::extraction::value_signs::{sign_of, value_signs};
use crate::pdf::structure::pipeline::{HyphenWitnesses, is_wrap_hyphen};
use crate::types::Table;
use std::collections::{BTreeMap, HashMap, HashSet};

/// `paragraphs` without the lines that `tables` print, or `None` when every line stays. The indices
/// do not move: a paragraph that loses all its lines is added to `gone`. A line of a paragraph in
/// `gone` counts as printed, so its twin elsewhere on the page does not leave as well.
pub(super) fn without_printed_lines(
    paragraphs: &[PdfParagraph],
    tables: &[(&Table, TableTokenCoverage)],
    hyphen_witnesses: &HyphenWitnesses,
    gone: &mut HashSet<usize>,
) -> Option<Vec<PdfParagraph>> {
    if tables.iter().all(|(table, _)| table.ocr_read.0.is_none()) {
        return None;
    }
    let texts: Vec<Vec<String>> = paragraphs
        .iter()
        .map(|paragraph| {
            let text = paragraph_effective_text(paragraph, hyphen_witnesses);
            paragraph_line_texts(paragraph, &text, hyphen_witnesses)
        })
        .collect();
    // A caption prints below the paragraph it belongs to, so both keep their lines. ~keep
    let captioned: HashSet<usize> = paragraphs.iter().filter_map(|p| p.caption_for).collect();
    let mut open: Vec<PageLine> = Vec::new();
    for (index, paragraph) in paragraphs.iter().enumerate() {
        let fixed = gone.contains(&index)
            || paragraph.caption_for.is_some()
            || captioned.contains(&index)
            || paragraph.lines.is_empty();
        open.extend(texts[index].iter().enumerate().map(|(line, text)| PageLine {
            paragraph: index,
            line,
            fixed,
            words: words_and_signs(text),
            tokens: sorted_tokens(text),
            letters: letters_of(text),
        }));
    }
    let mut printed = HashSet::new();
    for (table, _) in tables {
        let taken = lines_printed_by(table, &open);
        open.retain(|line| !taken.contains(&(line.paragraph, line.line)));
        printed.extend(taken);
    }
    if printed.is_empty() {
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
    Some(kept_paragraphs)
}

/// One line that the page still prints as text.
struct PageLine {
    paragraph: usize,
    line: usize,
    /// Whether the line must stay.
    fixed: bool,
    /// The words of the line and the signs that change a value.
    words: TokenCounts,
    /// The words alone, in order of the alphabet. A sign is no word.
    tokens: Vec<String>,
    letters: String,
}

/// The words of `line` in one string, so that `T O T A L` equals `TOTAL`.
fn letters_of(line: &str) -> String {
    table_coverage_tokens(line).concat()
}

/// The words of `line` without their order and without signs.
fn sorted_tokens(line: &str) -> Vec<String> {
    let mut tokens = table_coverage_tokens(line);
    tokens.sort_unstable();
    tokens
}

/// How often `text` holds each word and each sign that changes a value. No word is a sign, because a
/// word is its letters and digits.
fn words_and_signs(text: &str) -> TokenCounts {
    let mut counts = token_counts([text]);
    for (_, sign) in value_signs(text) {
        *counts.entry(sign.to_string()).or_insert(0) += 1;
    }
    // `(5)` and `5-` can stand for minus five, so both marks count as signs here. ~keep
    for (index, character) in text.char_indices() {
        let after = &text[index + character.len_utf8()..];
        let starts_value = |next: char| next.is_ascii_digit() || ".$€£¥".contains(next);
        let mark = if character == '(' && after.trim_start().starts_with(starts_value) {
            "("
        } else if sign_of(character) == Some('-')
            && text[..index].ends_with(|last: char| last.is_ascii_digit())
            && !after.starts_with(char::is_alphanumeric)
        {
            "5-"
        } else {
            continue;
        };
        *counts.entry(mark.to_string()).or_insert(0) += 1;
    }
    counts
}

/// All of `counts` in one count.
fn sum<'a>(counts: impl IntoIterator<Item = &'a TokenCounts>) -> TokenCounts {
    let mut total = TokenCounts::new();
    for (word, count) in counts.into_iter().flatten() {
        *total.entry(word.clone()).or_insert(0) += count;
    }
    total
}

/// The `(paragraph, line)` of each line of `open` that `table` prints.
///
/// A line leaves only when the output still holds, for each time that its words stand on the page,
/// one copy with every sign.
///
/// The lines of an OCR paragraph are spread evenly over its box, so no box on the page is evidence:
/// neither the box of a line, nor the box of a paragraph that is built again from such lines. The
/// place of a line comes from the read of the page that found the table. ~keep
fn lines_printed_by(table: &Table, open: &[PageLine]) -> HashSet<(usize, usize)> {
    let Some(read) = table.ocr_read.0.as_deref().filter(|_| table.bounding_box.is_some()) else {
        return HashSet::new();
    };
    let counts_of = |lines: &[String]| -> Vec<TokenCounts> { lines.iter().map(|line| words_and_signs(line)).collect() };
    let (inside, strays) = (counts_of(&read.inside), counts_of(&read.strays));
    let in_box = sum(inside.iter().chain(&strays));
    let inside = occurrences(&inside);
    // OCR can read a sign that the page line lacks, so a line outside is known by its words alone. ~keep
    let outside: HashSet<Vec<String>> = read.outside.iter().map(|line| sorted_tokens(line)).collect();
    let rows = table.cells.iter().map(|row| row.join(" "));
    let rows: Vec<TokenCounts> = rows
        .filter(|row| !letters_of(row).is_empty())
        .map(|row| words_and_signs(&row))
        .collect();
    let in_table = sum(&rows);
    let beside: HashSet<String> = read.outside.iter().map(|line| letters_of(line)).collect();
    // The page can join a word that wraps, so its line can hold letters of two lines of the read. ~keep
    let wrapped: Vec<String> = read
        .outside
        .windows(2)
        .filter(|pair| pair[0].trim_end().ends_with(is_wrap_hyphen))
        .map(|pair| letters_of(&pair[0]) + &letters_of(&pair[1]))
        .collect();
    let printed = occurrences(open.iter().map(|line| &line.words));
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
    // whole block. ~keep
    let in_doubt: HashSet<&[String]> = open
        .iter()
        .filter(|line| {
            let key = in_order(&line.words);
            printed.get(&key) > inside.get(&key) || line.words.keys().any(|word| in_table.get(word) < in_box.get(word))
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
        })
        .collect();
    // A line of one row pays before a line of several rows, and a long line before a short one. ~keep
    asked.sort_by_cached_key(|line| {
        (
            !rows.iter().any(|row| token_counts_within(&line.words, row)),
            std::cmp::Reverse(line.tokens.len()),
        )
    });
    // A row pays with its own words and signs, so the `<` of one row does not pay for another row. ~keep
    let mut left = rows.clone();
    asked
        .into_iter()
        .filter(|line| rows_pay_for(&line.words, &rows, &mut left))
        .map(|line| (line.paragraph, line.line))
        .collect()
}

/// How often each line occurs in `lines`. A lookup, because a page can hold thousands of lines.
fn occurrences<'a>(lines: impl IntoIterator<Item = &'a TokenCounts>) -> HashMap<BTreeMap<&'a str, usize>, usize> {
    let mut counts = HashMap::new();
    for words in lines {
        *counts.entry(in_order(words)).or_insert(0) += 1;
    }
    counts
}

/// `words` as a key that two lines with the same words share.
fn in_order(words: &TokenCounts) -> BTreeMap<&str, usize> {
    words.iter().map(|(word, count)| (word.as_str(), *count)).collect()
}

/// Whether one row still holds all of `words`, or whole neighbouring rows together hold them and no
/// other. `left` is what the lines before this one left of `rows`: each word of a cell pays once.
fn rows_pay_for(words: &TokenCounts, rows: &[TokenCounts], left: &mut [TokenCounts]) -> bool {
    if let Some(row) = left.iter_mut().find(|row| token_counts_within(words, row)) {
        for (word, count) in words {
            if let Some(rest) = row.get_mut(word) {
                *rest -= count;
            }
        }
        return true;
    }
    for start in 0..rows.len() {
        let mut joined = TokenCounts::new();
        for end in start..rows.len() {
            for (word, count) in &rows[end] {
                *joined.entry(word.clone()).or_insert(0) += count;
            }
            if joined == *words && left[start..=end] == rows[start..=end] {
                left[start..=end].iter_mut().for_each(TokenCounts::clear);
                return true;
            }
            if !token_counts_within(&joined, words) {
                break;
            }
        }
    }
    false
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
