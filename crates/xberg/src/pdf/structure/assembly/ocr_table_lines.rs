//! The lines of a page read by OCR that one of its printed tables already holds.
//!
//! The check of a whole paragraph keeps a block that joins the lines of a table with other text, so
//! the table and its lines both print. Here each line of such a block is asked alone. A line in
//! doubt stays: a repeated line is harmless where a lost one is not. ~keep

use super::{
    BoundingBox, PdfParagraph, TableTokenCoverage, TokenCounts, paragraph_effective_text, paragraph_line_texts,
    positioned_line_rect, token_counts, token_counts_within,
};
use crate::pdf::structure::pipeline::HyphenWitnesses;
use crate::types::Table;
use std::collections::{BTreeMap, HashMap, HashSet};

/// `paragraphs` without the lines that `tables` print, or `None` when every line stays. The indices
/// do not move: a paragraph that loses all its lines is added to `gone`, and a paragraph in `gone`
/// is not read.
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
    for (index, paragraph) in paragraphs.iter().enumerate().filter(|(index, _)| !gone.contains(index)) {
        let fixed = paragraph.caption_for.is_some() || captioned.contains(&index) || paragraph.lines.is_empty();
        open.extend(texts[index].iter().enumerate().map(|(line, text)| PageLine {
            paragraph: index,
            line,
            block: paragraph.block_bbox.filter(|_| !fixed),
            words: token_counts([text.as_str()]),
        }));
    }
    let mut printed = HashSet::new();
    for (table, coverage) in tables {
        let taken = lines_printed_by(table, coverage, &open);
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
    /// The box of its paragraph, or `None` for a line that must stay.
    block: Option<(f32, f32, f32, f32)>,
    words: TokenCounts,
}

/// The `(paragraph, line)` of each line of `open` that `table` prints.
///
/// The lines of an OCR paragraph are spread evenly over its box, so their boxes are no evidence. The
/// place of a line comes from the read of the page that found the table. ~keep
fn lines_printed_by(table: &Table, coverage: &TableTokenCoverage, open: &[PageLine]) -> HashSet<(usize, usize)> {
    let (Some(read), Some(bbox)) = (table.ocr_read.0.as_deref(), table.bounding_box) else {
        return HashSet::new();
    };
    let counts_of =
        |lines: &[String]| -> Vec<TokenCounts> { lines.iter().map(|line| token_counts([line.as_str()])).collect() };
    let (inside, outside) = (counts_of(&read.inside), counts_of(&read.outside));
    let (inside, outside) = (occurrences(&inside), occurrences(&outside));
    let printed = occurrences(open.iter().map(|line| &line.words));
    let in_box = token_counts(read.inside.iter().chain(&read.strays).map(String::as_str));
    let mut asked: Vec<&PageLine> = open
        .iter()
        .filter(|line| {
            let words = &line.words;
            let key = in_order(words);
            !words.is_empty()
                && line.block.is_some_and(|block| reaches_into(block, bbox))
                && !outside.contains_key(&key)
                && printed.get(&key) <= inside.get(&key)
                // The table can lack a word that the read has in its box. Then the line may be the only print. ~keep
                && words
                    .keys()
                    .all(|word| coverage.table.get(word).copied().unwrap_or(0) >= in_box.get(word).copied().unwrap_or(0))
        })
        .collect();
    // A line of one row pays before a line of several rows, and a long line before a short one. ~keep
    asked.sort_by_cached_key(|line| {
        (
            !coverage.rows.iter().any(|row| token_counts_within(&line.words, row)),
            std::cmp::Reverse(line.words.values().sum::<usize>()),
        )
    });
    let mut left = coverage.rows.clone();
    asked
        .into_iter()
        .filter(|line| rows_pay_for(&line.words, &coverage.rows, &mut left))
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

fn reaches_into((x0, y0, x1, y1): (f32, f32, f32, f32), bbox: BoundingBox) -> bool {
    f64::from(x0) < bbox.x1 && f64::from(x1) > bbox.x0 && f64::from(y0) < bbox.y1 && f64::from(y1) > bbox.y0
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

/// Leave only the lines `kept` of `paragraph`, whose lines read as `texts`.
fn keep_lines(paragraph: &mut PdfParagraph, texts: &[String], kept: &[usize]) {
    if !paragraph.text.is_empty() {
        paragraph.text = kept
            .iter()
            .map(|&line| texts[line].as_str())
            .collect::<Vec<_>>()
            .join("\n");
    }
    paragraph.lines = kept.iter().map(|&line| paragraph.lines[line].clone()).collect();
    paragraph.ocr_source_spans.clear();
    paragraph.block_bbox = paragraph
        .lines
        .iter()
        .filter_map(positioned_line_rect)
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)));
    paragraph.word_count = PdfParagraph::compute_word_count(&paragraph.text, &paragraph.lines);
}
