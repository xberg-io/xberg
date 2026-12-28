//! The native tables of the pages that an OCR read replaced.

use super::InternalDocument;
use super::mixed_tables::is_read_again;
use super::policy::OCR_MERGE_POLICY;
use super::reconcile::token_multiset;
use crate::types::internal::{ElementKind, ElementSource, InternalElement, RelationshipTarget};
use crate::types::{BoundingBox, Table};
use std::ops::Range;

/// Share of a read line's box that must lie in a table's box for the line to be a line of the table.
const MIN_LINE_AREA_IN_TABLE: f64 = 0.8;
/// Share of the words of such a line that the table's cells must hold. An OCR read misreads some, and a
/// line with less than this is not the table's text. ~keep
const MIN_PLACED_LINE_TOKEN_SHARE: f64 = 0.5;

/// Prints the native tables of the pages that a read replaced.
///
/// The merge of a read page drops its native elements, tables included, and a whole-document read has none,
/// while `tables` keeps the native tables that the read did not find. Each gets a table element where the
/// read's lines of it were, and those lines go. A line is the table's when it lies in the table's box, the
/// cells hold at least half of its words and each other word is close to a cell word that no line holds
/// as it is; a line with no box needs all of its words in the cells. A line with a word that no cell accounts
/// for stays beside its table, so that no word is lost. A paragraph that holds a table's words beside other
/// text loses the span of those words while the rest of the paragraph stays; a paragraph inside the table's
/// box goes whole when its words are mostly the table's. A table is left out, and keeps its text, only when
/// the text that stays holds every word of it. A table of a page whose text layer was rejected is left out
/// unless the read aligns with or holds its words. Where a table of the read covers a native one, only the
/// read's table prints. ~keep
///
/// Returns the tables of read pages that got no element, because the read prints their text. ~keep
pub(super) fn print_tables_of_read_pages(
    doc: &mut InternalDocument,
    is_read: &dyn Fn(u32) -> bool,
    is_rejected: &dyn Fn(u32) -> bool,
) -> ahash::AHashSet<u32> {
    let mut printed = vec![false; doc.tables.len()];
    for element in &doc.elements {
        if let ElementKind::Table { table_index } = element.kind
            && let Some(printed) = printed.get_mut(table_index as usize)
        {
            *printed = true;
        }
    }
    let read: Vec<&Table> = printed
        .iter()
        .zip(&doc.tables)
        .filter_map(|(printed, table)| printed.then_some(table))
        .collect();
    let mut missing: Vec<(u32, &Table)> = (0u32..)
        .zip(&doc.tables)
        .zip(&printed)
        .filter(|((_, table), printed)| {
            !**printed && is_read(table.page_number) && !is_read_again(table, read.iter().copied())
        })
        .map(|(entry, _)| entry)
        .collect();
    let mut withheld: ahash::AHashSet<u32> = missing.iter().map(|(table_index, _)| *table_index).collect();
    if missing.is_empty() {
        return withheld;
    }
    // Tables that land at one position print from the top of the page down. ~keep
    let top = |table: &Table| table.bounding_box.map_or(0.0, |bbox| bbox.y1);
    missing.sort_by(|(_, a), (_, b)| a.page_number.cmp(&b.page_number).then(top(b).total_cmp(&top(a))));

    let (claimed, claims) = claim_lines(&missing, &doc.elements, is_rejected);

    let mut inserted = Vec::with_capacity(missing.len());
    let mut partials: Vec<PartialEdit> = Vec::new();
    for ((table_index, table), claim) in missing.into_iter().zip(claims) {
        let Some(claim) = claim else {
            continue;
        };
        let mut element = InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(table.page_number);
        element.bbox = table.bounding_box;
        element.source = Some(ElementSource::Native);
        if let Some(&first) = claim.lines.first() {
            inserted.push((first, element.clone()));
            for span in &claim.spans {
                partials.push(PartialEdit {
                    element: span.element,
                    range: span.start..span.end,
                    table: None,
                    keep: span.keep.clone(),
                    contained: span.contained,
                });
            }
        } else if let Some((first, rest)) = claim.spans.split_first() {
            partials.push(PartialEdit {
                element: first.element,
                range: first.start..first.end,
                table: Some(element),
                keep: first.keep.clone(),
                contained: first.contained,
            });
            for span in rest {
                partials.push(PartialEdit {
                    element: span.element,
                    range: span.start..span.end,
                    table: None,
                    keep: span.keep.clone(),
                    contained: span.contained,
                });
            }
        } else {
            let at = position_on_page(table, &doc.elements);
            inserted.push((at, element));
        }
        withheld.remove(&table_index);
    }
    rewrite_elements(doc, &claimed, inserted, partials);
    withheld
}

/// Claims the lines of each table of `missing`, and returns which elements are claimed and the claim of
/// each table, `None` for a table that is left out.
fn claim_lines(
    missing: &[(u32, &Table)],
    elements: &[InternalElement],
    is_rejected: &dyn Fn(u32) -> bool,
) -> (Vec<bool>, Vec<Option<Claim>>) {
    let mut claimed = vec![false; elements.len()];
    let mut claims: Vec<Option<Claim>> = missing
        .iter()
        .map(|(_, table)| {
            if is_rejected(table.page_number) && read_contradicts_table_numbers(table, elements) {
                return None;
            }
            claim_lines_of(table, elements, &mut claimed)
        })
        .collect();
    // The words that already back a left-out table of a page, so that they back no second one. ~keep
    let mut spent = ahash::AHashMap::<u32, ahash::AHashMap<String, usize>>::new();
    // Only after every table has claimed, so that the lines of another table do not count as text left over. ~keep
    for ((_, table), claim) in missing.iter().zip(&mut claims) {
        let Some(found) = claim else {
            continue;
        };
        let words = token_multiset(table.cells.iter().flatten().map(String::as_str));
        if is_rejected(table.page_number) {
            let aligned = !found.lines.is_empty() || !found.spans.is_empty();
            if !aligned && !read_holds_table_words(&words, table.page_number, elements) {
                for &line in &found.lines {
                    claimed[line] = false;
                }
                *claim = None;
            }
            continue;
        }
        let rows_stay = rows_stay_in_the_read(table, found, elements, &claimed);
        let may_be_left_out = rows_stay
            || (found.lines.is_empty()
                && words.values().sum::<usize>() >= OCR_MERGE_POLICY.min_table_tokens_for_containment);
        if may_be_left_out
            && text_that_stays_holds(
                &words,
                found,
                elements,
                &claimed,
                table.page_number,
                spent.entry(table.page_number).or_default(),
            )
        {
            for &line in &found.lines {
                claimed[line] = false;
            }
            *claim = None;
        }
    }
    (claimed, claims)
}

/// A rejected layer cannot supply a table when OCR contradicts numbers in two
/// distinct rows. Two exact label words and the same number of values establish
/// a row comparison. Missing or ambiguous reads supply no evidence.
fn read_contradicts_table_numbers(table: &Table, elements: &[InternalElement]) -> bool {
    let native: Vec<Vec<_>> = table
        .cells
        .iter()
        .map(|row| row.iter().flat_map(|cell| signed_alignment_tokens(cell)).collect())
        .collect();
    if native.len() < 2 {
        return false;
    }

    let Some(bounds) = table.bounding_box else {
        return false;
    };
    // Never join labels or values across OCR lines or accept unplaced text as
    // evidence about this table. Without per-line boxes, a multiline block must
    // lie within the table; an overlapping block may contain unrelated rows.
    let read: Vec<_> = elements
        .iter()
        .filter(|element| is_read_text(element, table.page_number))
        .filter(|element| {
            element.bbox.is_some_and(|block| {
                let multiline = element
                    .text
                    .lines()
                    .filter(|line| !line.trim().is_empty())
                    .nth(1)
                    .is_some();
                if multiline {
                    box_within_table(&block, &bounds)
                } else {
                    share_inside(&block, &bounds) >= 0.5
                }
            })
        })
        .flat_map(|element| element.text.lines().map(signed_alignment_tokens))
        .collect();

    let mut contradictions = 0;
    for row in &native {
        let Some(last_label) = row.iter().rposition(|(token, _)| !is_number(token)) else {
            continue;
        };
        let values = &row[last_label + 1..];
        if last_label == 0 || values.is_empty() {
            continue;
        }
        let label = [&row[last_label - 1].0, &row[last_label].0];
        if !label.iter().all(|token| token.chars().any(char::is_alphabetic)) {
            continue;
        }
        let matches_label = |words: &[(String, Option<bool>)]| &words[0].0 == label[0] && &words[1].0 == label[1];
        // A label followed by a placeholder is still ambiguous, even though
        // that row cannot provide a numeric comparison itself.
        if native
            .iter()
            .flat_map(|row| row.windows(2))
            .filter(|words| matches_label(words))
            .take(2)
            .count()
            != 1
        {
            continue;
        }
        let mut matches = read.iter().flat_map(|line| {
            line.windows(2)
                .enumerate()
                .filter_map(move |(offset, words)| matches_label(words).then_some((line, offset)))
        });
        let Some((line, offset)) = matches.next() else {
            continue;
        };
        if matches.next().is_some() {
            continue;
        }

        let read_values = &line[offset + 2..];
        let value_count = read_values.iter().take_while(|(value, _)| is_number(value)).count();
        if value_count != values.len() {
            continue;
        }
        // Grouping and decimal punctuation alone are inconclusive. An
        // explicit minus changes the value, while an explicit plus is positive.
        if values
            .iter()
            .zip(read_values)
            .any(|((native, native_sign), (ocr, ocr_sign))| {
                let digits_differ = !native
                    .chars()
                    .filter(|c| c.is_numeric())
                    .eq(ocr.chars().filter(|c| c.is_numeric()));
                let signs_differ = matches!((native_sign, ocr_sign), (Some(a), Some(b)) if a != b);
                digits_differ || signs_differ
            })
        {
            contradictions += 1;
            if contradictions == 2 {
                return true;
            }
        }
    }
    false
}

/// Whether the read of `page` holds enough of `words` to corroborate a native table of a rejected text
/// layer. A table from a layer whose words OCR does not read is left out. ~keep
fn read_holds_table_words(words: &ahash::AHashMap<String, usize>, page: u32, elements: &[InternalElement]) -> bool {
    let total: usize = words.values().sum();
    if total < OCR_MERGE_POLICY.min_table_tokens_for_containment {
        return false;
    }
    let read = token_multiset(
        elements
            .iter()
            .filter(|element| element.page.is_none_or(|own| own == page))
            .filter(|element| element.source != Some(ElementSource::Native))
            .filter(|element| !matches!(element.kind, ElementKind::Table { .. } | ElementKind::Image { .. }))
            .map(|element| element.text.as_str()),
    );
    let matched: usize = words
        .iter()
        .map(|(word, count)| (*count).min(read.get(word).copied().unwrap_or_default()))
        .sum();
    matched as f64 / total as f64 >= OCR_MERGE_POLICY.min_table_token_representation
}

/// Whether the text of `page` that stays without the table of `claim`, its own lines included, holds every
/// one of `words` beside the `spent` ones. Adds `words` to `spent` if so.
fn text_that_stays_holds(
    words: &ahash::AHashMap<String, usize>,
    claim: &Claim,
    elements: &[InternalElement],
    claimed: &[bool],
    page: u32,
    spent: &mut ahash::AHashMap<String, usize>,
) -> bool {
    let stays = elements.iter().enumerate().filter(|(index, element)| {
        element.page.is_none_or(|own| own == page) && (!claimed[*index] || claim.lines.binary_search(index).is_ok())
    });
    let text = token_multiset(stays.map(|(_, element)| element.text.as_str()));
    let holds = words.iter().all(|(word, count)| {
        count + spent.get(word).copied().unwrap_or_default() <= text.get(word).copied().unwrap_or_default()
    });
    if holds {
        for (word, count) in words {
            *spent.entry(word.clone()).or_default() += count;
        }
    }
    holds
}

/// The lines of the read that a table takes.
struct Claim {
    /// Indices of the elements, in reading order.
    lines: Vec<usize>,
    /// Byte ranges of read paragraphs that hold the table beside other text.
    spans: Vec<SpanClaim>,
    /// The cell words that none of those lines holds.
    uncovered: ahash::AHashMap<String, usize>,
}

/// A byte range of one read element that holds text of the table.
#[derive(Clone)]
struct SpanClaim {
    element: usize,
    start: usize,
    end: usize,
    /// Words in the range that the table cells do not hold, kept as text.
    keep: String,
    /// Whether the whole read element lies inside the table's box.
    contained: bool,
}

/// A paragraph range a printing table removes, with the table element when it goes in that place.
struct PartialEdit {
    element: usize,
    range: Range<usize>,
    table: Option<InternalElement>,
    keep: String,
    contained: bool,
}

/// Whether `element` is text that a read found on `page`.
fn is_read_text(element: &InternalElement, page: u32) -> bool {
    element.page == Some(page)
        && element.source != Some(ElementSource::Native)
        && !matches!(element.kind, ElementKind::Table { .. } | ElementKind::Image { .. })
}

/// Claims the read elements that are lines of `table`. A line that holds a word that is no misread of a cell
/// word left over is not claimed, as that word would go with the line.
fn claim_lines_of(table: &Table, elements: &[InternalElement], claimed: &mut [bool]) -> Option<Claim> {
    // The other lines are matched again without such a line, so that the cell words it took go back to them. ~keep
    let mut kept = ahash::AHashSet::new();
    loop {
        let (claim, unaccounted) = match_lines(table, elements, claimed, &kept);
        if unaccounted.is_empty() {
            for &line in &claim.lines {
                claimed[line] = true;
            }
            return Some(claim);
        }
        kept.extend(unaccounted);
    }
}

/// Matches the lines of `table` among the elements that are neither `claimed` nor `kept`. Also returns the
/// matched lines that hold a word that no cell accounts for.
fn match_lines(
    table: &Table,
    elements: &[InternalElement],
    claimed: &[bool],
    kept: &ahash::AHashSet<usize>,
) -> (Claim, Vec<usize>) {
    let mut words = token_multiset(table.cells.iter().flatten().map(String::as_str));
    let words_in_table: usize = words.values().sum();
    let mut lines = Vec::new();
    let mut spans = Vec::new();
    let mut misread = Vec::new();
    for (index, (element, claimed)) in elements.iter().zip(claimed.iter()).enumerate() {
        if *claimed || kept.contains(&index) || !is_read_text(element, table.page_number) {
            continue;
        }
        let tokens = token_multiset([element.text.as_str()]);
        let total: usize = tokens.values().sum();
        if total == 0 {
            continue;
        }
        let matched: usize = tokens
            .iter()
            .map(|(token, count)| (*count).min(words.get(token).copied().unwrap_or_default()))
            .sum();
        let share = matched as f64 / total as f64;
        let is_line = match (element.bbox, table.bounding_box) {
            (Some(line), Some(own)) => {
                share >= MIN_PLACED_LINE_TOKEN_SHARE && share_inside(&line, &own) >= MIN_LINE_AREA_IN_TABLE
            }
            // The element can be a whole paragraph, and all of it goes, so no word may be missing from the cells.
            // Few words can match by chance, unless they are the whole table. ~keep
            _ => {
                matched == total
                    && (total >= OCR_MERGE_POLICY.min_table_tokens_for_containment || total == words_in_table)
            }
        };
        if !is_line {
            continue;
        }
        for (token, count) in tokens {
            let remaining = words.get_mut(&token);
            let taken = remaining.map_or(0, |remaining| {
                let taken = count.min(*remaining);
                *remaining -= taken;
                taken
            });
            misread.extend(std::iter::repeat_n((token, index), count - taken));
        }
        lines.push(index);
    }
    // Paired after every line has taken its exact words, and in one order whatever the map yields. ~keep
    misread.sort_unstable();
    let mut unaccounted = Vec::new();
    for (token, index) in misread {
        let nearest = words
            .iter_mut()
            .filter(|(_, remaining)| **remaining > 0)
            .filter_map(|(word, remaining)| Some((misread_distance(&token, word)?, word, remaining)))
            .min_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
        match nearest {
            Some((_, _, remaining)) => *remaining -= 1,
            None => unaccounted.push(index),
        }
    }
    if unaccounted.is_empty() {
        let sequence: Vec<String> = table
            .cells
            .iter()
            .flatten()
            .flat_map(|cell| alignment_tokens(cell))
            .collect();
        for (index, (element, claimed)) in elements.iter().zip(claimed.iter()).enumerate() {
            if *claimed || lines.contains(&index) || !is_read_text(element, table.page_number) {
                continue;
            }
            let overlap = match (element.bbox, table.bounding_box) {
                (Some(line), Some(own)) => share_inside(&line, &own),
                _ => 0.0,
            };
            if overlap < 0.5 {
                continue;
            }
            let tokens = tokens_with_ranges(&element.text);
            let Some(pairs) = align_table_to_text(&sequence, &tokens) else {
                continue;
            };
            let (Some(first), Some(last)) = (pairs.first(), pairs.last()) else {
                continue;
            };
            let mut table_counts = ahash::AHashMap::<String, usize>::new();
            for token in &sequence {
                *table_counts.entry(token.clone()).or_default() += 1;
            }
            let start = extend_prefix(&tokens, first.1, &table_counts);
            let end = extend_suffix(&tokens, last.1 + 1, &table_counts).saturating_sub(1);
            let contained = match (element.bbox, table.bounding_box) {
                (Some(line), Some(own)) => box_within_table(&line, &own),
                _ => false,
            };
            if contained
                && sequence.len() < OCR_MERGE_POLICY.min_table_tokens_for_containment
                && tokens[..start]
                    .iter()
                    .chain(&tokens[end + 1..])
                    .any(|token| is_number(&token.token))
            {
                continue;
            }
            let span_tokens = end + 1 - start;
            let required = 4.min(sequence.len());
            if pairs.len() < required
                || pairs.len().saturating_mul(2) < span_tokens
                || span_tokens > sequence.len().saturating_mul(2)
            {
                continue;
            }
            for (table_index, _) in &pairs {
                if let Some(count) = words.get_mut(&sequence[*table_index]) {
                    *count = count.saturating_sub(1);
                }
            }
            words.retain(|_, count| *count > 0);
            let keep = unheld_tokens(&sequence, &tokens, start..end + 1, &element.text);
            spans.push(SpanClaim {
                element: index,
                start: tokens[start].range.start,
                end: tokens[end].range.end,
                keep,
                contained,
            });
        }
    }
    lines.sort_unstable();
    lines.dedup();
    let claim = Claim {
        lines,
        spans,
        uncovered: words,
    };
    (claim, unaccounted)
}

/// The words of `tokens[range]` that the table cells do not hold, in order and without duplicates
/// from one source word. They stay beside the table, so a removed range loses no word that the
/// table does not print. ~keep
fn unheld_tokens(sequence: &[String], tokens: &[TextToken], range: std::ops::Range<usize>, text: &str) -> String {
    let held: ahash::AHashSet<&str> = sequence.iter().map(String::as_str).collect();
    let mut keep = String::new();
    let mut kept_range: Option<&Range<usize>> = None;
    for token in tokens.iter().take(range.end).skip(range.start) {
        let word = &text[token.range.clone()];
        if held.contains(token.token.as_str())
            || !word.chars().any(char::is_alphabetic)
            || kept_range.is_some_and(|own| own == &token.range)
        {
            continue;
        }
        if !keep.is_empty() {
            keep.push(' ');
        }
        keep.push_str(word);
        kept_range = Some(&token.range);
    }
    keep
}

/// A token of read text with its byte range in the element.
struct TextToken {
    token: String,
    range: Range<usize>,
}

/// The non-empty normalized tokens of `text`, each with the byte range it came from.
fn tokens_with_ranges(text: &str) -> Vec<TextToken> {
    let mut tokens = Vec::new();
    let mut offset = 0;
    for word in text.split_whitespace() {
        let Some(relative) = text[offset..].find(word) else {
            continue;
        };
        let start = offset + relative;
        let end = start + word.len();
        offset = end;
        let range = start..end;
        for token in alignment_tokens(word) {
            tokens.push(TextToken {
                token,
                range: range.clone(),
            });
        }
    }
    tokens
}

/// Normalized tokens of a table cell or read word, splitting at the dashes separating a label from its text.
fn alignment_tokens(text: &str) -> Vec<String> {
    text.split_whitespace()
        .flat_map(|word| word.split(['-', '–', '—', '−']))
        .flat_map(super::normalized_pdf_tokens)
        .collect()
}

/// Alignment tokens with the sign of their original numeric word. A range or
/// other compound word has no unambiguous single sign.
fn signed_alignment_tokens(text: &str) -> Vec<(String, Option<bool>)> {
    tokens_with_ranges(text)
        .into_iter()
        .map(|token| {
            let sign = numeric_word_sign(&text[token.range.clone()]);
            (token.token, sign)
        })
        .collect()
}

/// Whether a standalone numeric word is negative. An unsigned value and an
/// explicit plus have the same sign. Do not assign a sign to ranges.
fn numeric_word_sign(word: &str) -> Option<bool> {
    let word = word
        .trim_end_matches([',', '.'])
        .trim_matches(|c| matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | ';' | ':'))
        .trim_end_matches([',', '.']);
    let word = word.strip_suffix('%').unwrap_or(word);
    let (negative, digits) = match word.strip_prefix(['-', '−', '–', '+']) {
        Some(digits) => (word.starts_with(['-', '−', '–']), digits),
        None => (false, word),
    };
    (is_number(digits) && digits.chars().all(|c| c.is_numeric() || matches!(c, '.' | ','))).then_some(negative)
}

/// Pairs of indices into `table` and `element` of the densest in-order token alignment.
fn align_table_to_text(table: &[String], element: &[TextToken]) -> Option<Vec<(usize, usize)>> {
    let (n, m) = (table.len(), element.len());
    if n == 0 || m == 0 {
        return None;
    }
    let mut scores = vec![vec![0i32; m + 1]; n + 1];
    let mut best = (0i32, 0usize, 0usize);
    for i in 1..=n {
        for j in 1..=m {
            let mut value = (scores[i - 1][j] - 1).max(scores[i][j - 1] - 1).max(0);
            if table[i - 1] == element[j - 1].token {
                value = value.max(scores[i - 1][j - 1] + 2);
            }
            scores[i][j] = value;
            if value > best.0 {
                best = (value, i, j);
            }
        }
    }
    let mut pairs = Vec::new();
    let (mut i, mut j) = (best.1, best.2);
    while i > 0 && j > 0 && scores[i][j] > 0 {
        let current = scores[i][j];
        if table[i - 1] == element[j - 1].token && scores[i - 1][j - 1] + 2 == current {
            pairs.push((i - 1, j - 1));
            i -= 1;
            j -= 1;
        } else if scores[i - 1][j] - 1 == current {
            i -= 1;
        } else if scores[i][j - 1] - 1 == current {
            j -= 1;
        } else {
            break;
        }
    }
    pairs.reverse();
    (!pairs.is_empty()).then_some(pairs)
}

/// Earliest token before `end` such that the tokens from there to `end` are mostly in the table.
fn extend_prefix(tokens: &[TextToken], end: usize, table: &ahash::AHashMap<String, usize>) -> usize {
    let mut counts = table.clone();
    let mut matched = 0usize;
    let mut length = 0usize;
    let mut best = end;
    for token in tokens[..end].iter().rev() {
        length += 1;
        if let Some(remaining) = counts.get_mut(&token.token)
            && *remaining > 0
        {
            *remaining -= 1;
            matched += 1;
        }
        if matched * 4 >= length * 3 {
            best = end - length;
        }
    }
    best
}

/// One past the latest token after `start` such that the tokens from `start` to there are mostly in the table.
fn extend_suffix(tokens: &[TextToken], start: usize, table: &ahash::AHashMap<String, usize>) -> usize {
    let mut counts = table.clone();
    let mut matched = 0usize;
    let mut length = 0usize;
    let mut best = start;
    for token in &tokens[start..] {
        length += 1;
        if let Some(remaining) = counts.get_mut(&token.token)
            && *remaining > 0
        {
            *remaining -= 1;
            matched += 1;
        }
        if matched * 4 >= length * 3 {
            best = start + length;
        }
    }
    best
}

/// Whether `token` reads as a number, with the decimal separators a number may carry.
fn is_number(token: &str) -> bool {
    token.chars().any(char::is_numeric)
        && token
            .chars()
            .all(|character| character.is_numeric() || matches!(character, '.' | ','))
}

/// The edit distance of `read` from `word` when it is small enough for `read` to be a misread of `word`:
/// one edit, or a quarter of the longer word, and never all of it. A number in the line stays beside the
/// table, because the right number of a line can be the one the table misreads.
fn misread_distance(read: &str, word: &str) -> Option<usize> {
    if is_number(read) {
        return None;
    }
    let has_digit = read.chars().chain(word.chars()).any(|c| c.is_ascii_digit());
    let read_folded = ocr_confusable_digits(read, has_digit);
    let word_folded = ocr_confusable_digits(word, has_digit);
    let longest = read_folded.chars().count().max(word_folded.chars().count());
    let distance = strsim::levenshtein(&read_folded, &word_folded);
    (distance <= (longest / 4).max(1) && distance < longest).then_some(distance)
}

/// Fold OCR confusions of digits and letters when one side of a table comparison holds a digit:
/// `Bll` reads `B11`, `lO` reads `10`. ~keep
fn ocr_confusable_digits(token: &str, has_digit: bool) -> String {
    if !has_digit {
        return token.to_string();
    }
    token
        .chars()
        .map(|c| match c {
            'l' | 'i' => '1',
            'o' => '0',
            's' => '5',
            'b' => '8',
            _ => c,
        })
        .collect()
}

/// Whether unclaimed text of the read holds most of the cell words that the claimed lines lack. Text wholly
/// outside the table's box is not counted: words there are prose, not rows of the table. ~keep
fn rows_stay_in_the_read(table: &Table, claim: &Claim, elements: &[InternalElement], claimed: &[bool]) -> bool {
    let mut left = ahash::AHashMap::<String, usize>::new();
    for (index, element) in elements.iter().enumerate() {
        let outside = match (element.bbox, table.bounding_box) {
            (Some(line), Some(own)) => share_inside(&line, &own) <= 0.0,
            _ => false,
        };
        if claimed[index] || !is_read_text(element, table.page_number) || outside {
            continue;
        }
        let ranges: Vec<Range<usize>> = claim
            .spans
            .iter()
            .filter(|span| span.element == index)
            .map(|span| span.start..span.end)
            .collect();
        let text = text_outside_ranges(&element.text, &ranges);
        for (token, count) in token_multiset([text.as_str()]) {
            *left.entry(token).or_default() += count;
        }
    }
    let held: usize = claim
        .uncovered
        .iter()
        .map(|(word, count)| (*count).min(left.get(word).copied().unwrap_or_default()))
        .sum();
    held * 2 > claim.uncovered.values().sum::<usize>()
}

/// Whether `line` lies inside `table`, allowing a small slack at the edges for pixel rounding.
fn box_within_table(line: &BoundingBox, table: &BoundingBox) -> bool {
    let slack = ((table.x1 - table.x0).min(table.y1 - table.y0) * 0.02).max(2.0);
    line.x0 >= table.x0 - slack
        && line.x1 <= table.x1 + slack
        && line.y0 >= table.y0 - slack
        && line.y1 <= table.y1 + slack
}

/// The share of the area of `line` that lies in `table`.
fn share_inside(line: &BoundingBox, table: &BoundingBox) -> f64 {
    let width = (line.x1.min(table.x1) - line.x0.max(table.x0)).max(0.0);
    let height = (line.y1.min(table.y1) - line.y0.max(table.y0)).max(0.0);
    let area = (line.x1 - line.x0) * (line.y1 - line.y0);
    if area > 0.0 { width * height / area } else { 0.0 }
}

/// Where a table that no line was claimed for goes: before the first element of its page that lies lower,
/// else behind its page.
fn position_on_page(table: &Table, elements: &[InternalElement]) -> usize {
    let page = table.page_number;
    let middle = |bbox: &BoundingBox| (bbox.y0 + bbox.y1) / 2.0;
    let lower = table.bounding_box.and_then(|own| {
        elements.iter().position(|element| {
            element.page == Some(page) && element.bbox.is_some_and(|bbox| middle(&bbox) < middle(&own))
        })
    });
    lower
        .or_else(|| {
            let last = elements
                .iter()
                .rposition(|element| element.page.is_some_and(|own| own <= page));
            last.map(|last| last + 1)
        })
        .or_else(|| elements.iter().position(|element| element.page.is_some()))
        .unwrap_or(elements.len())
}

/// `text` without the bytes in `ranges`.
fn text_outside_ranges(text: &str, ranges: &[Range<usize>]) -> String {
    let mut kept = String::new();
    let mut cursor = 0;
    let mut sorted = ranges.to_vec();
    sorted.sort_by_key(|range| range.start);
    for range in sorted {
        if range.start > cursor && range.start <= text.len() {
            kept.push_str(&text[cursor..range.start]);
        }
        cursor = cursor.max(range.end.min(text.len()));
    }
    if cursor < text.len() {
        kept.push_str(&text[cursor..]);
    }
    kept
}

/// The trimmed `piece`; inside a table block of the read, bare numbers and marks around the table
/// cells are dropped, as the cells print the values. ~keep
fn text_keeping_words(piece: &str, inside_table_block: bool) -> String {
    let trimmed = piece.trim();
    if !inside_table_block {
        return trimmed.to_string();
    }
    trimmed
        .split_whitespace()
        .filter(|word| word.chars().any(char::is_alphabetic))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Drops the `removed` elements, puts each element of `inserted` before the element at its index,
/// trims the paragraph `partials` and puts their tables in place, and moves the relationships along.
/// A relationship of a dropped element goes with it.
fn rewrite_elements(
    doc: &mut InternalDocument,
    removed: &[bool],
    mut inserted: Vec<(usize, InternalElement)>,
    mut partials: Vec<PartialEdit>,
) {
    inserted.sort_by_key(|(at, _)| *at);
    partials.sort_by_key(|edit| (edit.element, edit.range.start));
    let mut inserted = inserted.into_iter().peekable();
    let mut partials = partials.into_iter().peekable();
    let old = std::mem::take(&mut doc.elements);
    let mut moved = vec![None; old.len()];
    for (index, element) in old.into_iter().enumerate() {
        while let Some((_, table)) = inserted.next_if(|(at, _)| *at <= index) {
            doc.elements.push(table);
        }
        let mut edits = Vec::new();
        while let Some(edit) = partials.next_if(|edit| edit.element == index) {
            edits.push(edit);
        }
        if !removed[index] && !edits.is_empty() {
            let has_table = edits.iter().any(|edit| edit.table.is_some());
            if has_table {
                let mut cursor = 0usize;
                let mut first_emitted = None;
                let contained = edits.iter().any(|edit| edit.contained);
                for edit in edits {
                    let start = edit.range.start.min(element.text.len());
                    let end = edit.range.end.min(element.text.len());
                    if start > cursor {
                        let piece = text_keeping_words(&element.text[cursor..start], contained);
                        if !piece.is_empty() {
                            let mut fragment = element.clone();
                            fragment.text = piece.to_string();
                            if first_emitted.is_none() {
                                first_emitted = Some(doc.elements.len() as u32);
                            }
                            doc.elements.push(fragment);
                        }
                    }
                    if let Some(table) = edit.table {
                        if first_emitted.is_none() {
                            first_emitted = Some(doc.elements.len() as u32);
                        }
                        doc.elements.push(table);
                    }
                    if !edit.keep.is_empty() {
                        let mut fragment = element.clone();
                        fragment.text = edit.keep;
                        if first_emitted.is_none() {
                            first_emitted = Some(doc.elements.len() as u32);
                        }
                        doc.elements.push(fragment);
                    }
                    cursor = cursor.max(end);
                }
                let piece = text_keeping_words(&element.text[cursor.min(element.text.len())..], contained);
                if !piece.is_empty() {
                    let mut fragment = element.clone();
                    fragment.text = piece.to_string();
                    if first_emitted.is_none() {
                        first_emitted = Some(doc.elements.len() as u32);
                    }
                    doc.elements.push(fragment);
                }
                moved[index] = first_emitted;
            } else {
                let inside_table_block = edits.iter().any(|edit| edit.contained);
                let mut replaced = element.text.clone();
                let mut sorted = edits;
                sorted.sort_by_key(|edit| std::cmp::Reverse(edit.range.start));
                for edit in sorted {
                    let start = edit.range.start.min(replaced.len());
                    let end = edit.range.end.min(replaced.len());
                    if start <= end {
                        replaced.replace_range(start..end, &edit.keep);
                    }
                }
                let words: Vec<&str> = replaced
                    .split_whitespace()
                    .filter(|word| !inside_table_block || word.chars().any(char::is_alphabetic))
                    .collect();
                let kept = words.join(" ");
                if !kept.is_empty() {
                    let mut fragment = element;
                    fragment.text = kept;
                    moved[index] = Some(doc.elements.len() as u32);
                    doc.elements.push(fragment);
                }
            }
        } else if !removed[index] {
            moved[index] = Some(doc.elements.len() as u32);
            doc.elements.push(element);
        }
    }
    doc.elements.extend(inserted.map(|(_, table)| table));
    let new_index = |old: u32| moved.get(old as usize).copied().flatten();
    doc.relationships.retain_mut(|relationship| {
        let Some(source) = new_index(relationship.source) else {
            return false;
        };
        relationship.source = source;
        if let RelationshipTarget::Index(target) = &mut relationship.target {
            let Some(moved_target) = new_index(*target) else {
                return false;
            };
            *target = moved_target;
        }
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Table;
    use crate::types::internal::{Relationship, RelationshipKind};

    fn table(page_number: u32, words: &str) -> Table {
        Table {
            cells: vec![words.split(' ').map(str::to_owned).collect()],
            page_number,
            ..Default::default()
        }
    }

    fn reads(pages: &'static [u32]) -> impl Fn(u32) -> bool {
        move |page| pages.contains(&page)
    }

    fn print_tables(doc: &mut InternalDocument, is_read: &dyn Fn(u32) -> bool) -> ahash::AHashSet<u32> {
        super::print_tables_of_read_pages(doc, is_read, &|_| false)
    }

    /// The text of each element, and the page and index of each table.
    fn printed(doc: &InternalDocument) -> Vec<String> {
        let shown = |element: &InternalElement| match element.kind {
            ElementKind::Table { table_index } => format!("table {table_index} on {:?}", element.page.unwrap()),
            _ => element.text.clone(),
        };
        doc.elements.iter().map(shown).collect()
    }

    fn two_read_pages() -> InternalDocument {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "one", 0).with_page(1));
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "two", 0).with_page(2));
        doc
    }

    #[test]
    fn a_table_prints_after_the_text_of_its_page() {
        let mut doc = two_read_pages();
        doc.tables = vec![table(1, "3.06 2489"), table(1, "3.07 2452"), table(2, "3.08 2416")];
        doc.relationships.push(Relationship {
            source: 1,
            target: RelationshipTarget::Index(0),
            kind: RelationshipKind::FootnoteReference,
        });

        print_tables(&mut doc, &reads(&[1, 2]));

        assert_eq!(
            printed(&doc),
            ["one", "table 0 on 1", "table 1 on 1", "two", "table 2 on 2"]
        );
        assert_eq!(
            doc.relationships[0].source, 3,
            "the relationship still starts at \"two\""
        );
        assert!(matches!(doc.relationships[0].target, RelationshipTarget::Index(0)));
    }

    #[test]
    fn a_page_keeps_the_tables_of_its_read_and_an_unread_page_changes_nothing() {
        let mut doc = two_read_pages();
        doc.tables = vec![table(1, "3.06 2489"), table(1, "3,06 2489"), table(2, "3.08 2416")];
        doc.push_element(InternalElement::text(ElementKind::Table { table_index: 1 }, "", 0).with_page(1));

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["one", "two", "table 1 on 1"]);
    }

    /// Specks at the edge of a scan read as a table, over a native table that they do not cover.
    #[test]
    fn a_native_table_prints_beside_a_read_table_at_another_place() {
        let placed = |y0: f64, y1: f64, words: &str| Table {
            bounding_box: Some(crate::types::BoundingBox {
                x0: 50.0,
                y0,
                x1: 550.0,
                y1,
            }),
            ..table(1, words)
        };
        let print = |read: Table| {
            let mut doc = two_read_pages();
            doc.tables = vec![placed(100.0, 700.0, "3.06 2489"), read];
            doc.push_element(InternalElement::text(ElementKind::Table { table_index: 1 }, "", 0).with_page(1));
            print_tables(&mut doc, &reads(&[1]));
            printed(&doc)
        };
        assert_eq!(
            print(placed(770.0, 790.0, "oe rat")),
            ["one", "two", "table 1 on 1", "table 0 on 1"]
        );
        assert_eq!(print(placed(110.0, 700.0, "3,06 2489")), ["one", "two", "table 1 on 1"]);
    }

    const ROWS: &str = "3.06 2489 7149 3481 2.892 1631 4.483 1.97772";

    fn boxed(y0: f64, y1: f64) -> BoundingBox {
        BoundingBox {
            x0: 50.0,
            y0,
            x1: 550.0,
            y1,
        }
    }

    fn line(text: &str, y0: f64, y1: f64) -> InternalElement {
        let mut element = InternalElement::text(ElementKind::Paragraph, text, 0).with_page(1);
        element.bbox = Some(boxed(y0, y1));
        element
    }

    fn placed_table(y0: f64, y1: f64, words: &str) -> Table {
        Table {
            bounding_box: Some(boxed(y0, y1)),
            ..table(1, words)
        }
    }

    #[test]
    fn a_rejected_table_cannot_override_contradictory_numbers_in_two_labelled_rows() {
        let first = "Crew Lindqvist Crane north 38.5 1,424.50";
        let second = "Crew Okonkwo Crane south 41.0 1,517.00";
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line(first, 430.0, 445.0));
        doc.push_element(line(second, 415.0, 430.0));
        doc.tables = vec![Table {
            cells: vec![
                ["Crew Lindqvist", "Crane north", "61.8", "4,757.83"]
                    .map(str::to_string)
                    .to_vec(),
                ["Crew Okonkwo", "Crane south", "74.3", "4,840.33"]
                    .map(str::to_string)
                    .to_vec(),
            ],
            ..placed_table(400.0, 450.0, "")
        }];

        let table = &doc.tables[0];
        let read = &doc.elements;
        assert!(super::read_contradicts_table_numbers(table, read));
        assert!(!super::read_contradicts_table_numbers(table, &read[..1]));
        assert!(!super::read_contradicts_table_numbers(
            table,
            &[read[0].clone(), line("Crew Okonkwo Crane south 41.0", 415.0, 430.0)]
        ));

        let withheld = super::print_tables_of_read_pages(&mut doc, &reads(&[1]), &|_| true);
        assert!(withheld.contains(&0));
        assert_eq!(printed(&doc), [first, second]);
    }

    #[test]
    fn a_label_without_a_numeric_suffix_still_makes_the_label_ambiguous() {
        let table = Table {
            cells: vec![
                vec!["blue crane".into(), "12".into()],
                vec!["blue crane".into()],
                vec!["red crane".into(), "13".into()],
            ],
            ..placed_table(400.0, 450.0, "")
        };
        let read = [line("blue crane 90", 430.0, 445.0), line("red crane 91", 415.0, 430.0)];
        assert!(!super::read_contradicts_table_numbers(&table, &read));
    }

    #[test]
    fn a_label_followed_by_a_placeholder_still_makes_the_label_ambiguous() {
        let table = Table {
            cells: vec![
                vec!["blue crane".into(), "12".into()],
                vec!["blue crane".into(), "N/A".into()],
                vec!["red crane".into(), "13".into()],
            ],
            ..placed_table(400.0, 450.0, "")
        };
        let read = [line("blue crane 90", 430.0, 445.0), line("red crane 91", 415.0, 430.0)];
        assert!(!super::read_contradicts_table_numbers(&table, &read));
    }

    #[test]
    fn contradictory_numeric_signs_are_preserved_without_counting_punctuation() {
        let table = Table {
            cells: vec![
                vec!["blue crane".into(), "−12".into()],
                vec!["red crane".into(), "-13".into()],
            ],
            ..placed_table(400.0, 450.0, "")
        };
        let positive = [line("blue crane +12", 430.0, 445.0), line("red crane 13", 415.0, 430.0)];
        let negative = [
            line("blue crane -12", 430.0, 445.0),
            line("red crane −13", 415.0, 430.0),
        ];
        assert!(super::read_contradicts_table_numbers(&table, &positive));
        assert!(!super::read_contradicts_table_numbers(&table, &negative));
        let unsigned = Table {
            cells: vec![
                vec!["blue crane".into(), "1,200".into()],
                vec!["red crane".into(), "13.0".into()],
            ],
            ..placed_table(400.0, 450.0, "")
        };
        let formatted = [
            line("blue crane +1200", 430.0, 445.0),
            line("red crane +130", 415.0, 430.0),
        ];
        assert!(!super::read_contradicts_table_numbers(&unsigned, &formatted));
        assert_eq!(super::numeric_word_sign("10-20"), None);
    }

    #[test]
    fn signed_percentages_and_en_dash_negatives_contradict_positive_ocr() {
        for (first, second, ocr_first, ocr_second) in [("-12%", "-13%", "12%", "13%"), ("–12", "–13", "12", "13")] {
            let mut doc = InternalDocument::new("pdf");
            let first_read = format!("blue crane {ocr_first}");
            let second_read = format!("red crane {ocr_second}");
            doc.push_element(line(&first_read, 430.0, 445.0));
            doc.push_element(line(&second_read, 415.0, 430.0));
            doc.tables = vec![Table {
                cells: vec![
                    vec!["blue crane".into(), first.into()],
                    vec!["red crane".into(), second.into()],
                ],
                ..placed_table(400.0, 450.0, "")
            }];

            assert!(super::read_contradicts_table_numbers(&doc.tables[0], &doc.elements));
            let withheld = super::print_tables_of_read_pages(&mut doc, &reads(&[1]), &|_| true);
            assert!(withheld.contains(&0));
            assert_eq!(printed(&doc), [first_read, second_read]);
        }
        assert_eq!(super::numeric_word_sign("(-12%),"), Some(true));
        assert_eq!(super::numeric_word_sign("–12%"), Some(true));
        assert_eq!(super::numeric_word_sign("+12%"), Some(false));
        assert_eq!(super::numeric_word_sign("10–20%"), None);
    }

    #[test]
    fn unrelated_or_unplaced_ocr_lines_cannot_contradict_table_rows() {
        let table = Table {
            cells: vec![
                vec!["blue crane".into(), "12".into()],
                vec!["red crane".into(), "13".into()],
            ],
            ..placed_table(400.0, 450.0, "")
        };
        let split = [
            line("blue", 430.0, 445.0),
            line("crane 90", 415.0, 430.0),
            line("red", 430.0, 445.0),
            line("crane 91", 415.0, 430.0),
        ];
        assert!(!super::read_contradicts_table_numbers(&table, &split));
        let mut unplaced = [line("blue crane 90", 430.0, 445.0), line("red crane 91", 415.0, 430.0)];
        unplaced[0].bbox = None;
        unplaced[1].bbox = None;
        assert!(!super::read_contradicts_table_numbers(&table, &unplaced));
    }

    #[test]
    fn overlapping_multiline_blocks_cannot_supply_unplaced_table_rows() {
        let table = Table {
            cells: vec![
                vec!["blue crane".into(), "12".into()],
                vec!["red crane".into(), "13".into()],
            ],
            ..placed_table(400.0, 450.0, "")
        };
        let text = "blue crane 90\nred crane 91";
        let overlapping = line(text, 390.0, 445.0);
        assert!(super::share_inside(&overlapping.bbox.unwrap(), &table.bounding_box.unwrap()) >= 0.5);
        assert!(!super::read_contradicts_table_numbers(&table, &[overlapping]));
        assert!(super::read_contradicts_table_numbers(
            &table,
            &[line(text, 405.0, 445.0)]
        ));
        assert!(super::read_contradicts_table_numbers(
            &table,
            &[line("blue crane 90", 390.0, 420.0), line("red crane 91", 430.0, 460.0)]
        ));
    }

    #[test]
    fn lines_that_hold_the_words_of_a_table_give_way_to_it() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, ROWS, 0).with_page(1));
        doc.tables = vec![table(1, ROWS)];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["table 0 on 1"]);
    }

    #[test]
    fn a_table_that_prose_of_the_read_holds_is_not_printed_again() {
        let prose = format!("the flow values are {ROWS} for every Mach number listed in this part of the report");
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, prose.clone(), 0).with_page(1));
        doc.tables = vec![table(1, ROWS)];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), [prose]);
    }

    #[test]
    fn a_paragraph_with_a_word_that_the_table_lacks_stays_and_the_table_is_not_printed_again() {
        let paragraph = format!("Warning: {ROWS} 1.2071 0.4152 33.6");
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, paragraph.clone(), 0).with_page(1));
        doc.tables = vec![table(1, &format!("{ROWS} 1.2071 0.4152 33.6"))];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), [paragraph]);
    }

    #[test]
    fn a_short_paragraph_that_is_the_whole_table_gives_way_to_it() {
        let mut doc = InternalDocument::new("pdf");
        for text in ["Total 100", "Total"] {
            doc.push_element(InternalElement::text(ElementKind::Paragraph, text, 0).with_page(1));
        }
        doc.tables = vec![table(1, "Total 100")];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["table 0 on 1", "Total"]);
    }

    #[test]
    fn each_table_takes_the_place_of_its_lines_and_the_text_around_them_stays() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("Heading above", 720.0, 735.0));
        doc.push_element(line("Code Unit F3 OF 10", 680.0, 695.0));
        doc.push_element(line("VEX 11 A V/V", 660.0, 675.0));
        doc.push_element(line("Code Operand Encoding", 500.0, 515.0));
        doc.push_element(line("Op Tuple NA ModRM", 420.0, 435.0));
        doc.push_element(line("Footnote below", 100.0, 115.0));
        doc.tables = vec![
            placed_table(400.0, 450.0, "Op Tuple NA ModRM"),
            placed_table(650.0, 700.0, "Code Unit F3 0F 10 VEX 11 A V/V"),
        ];
        doc.relationships.push(Relationship {
            source: 5,
            target: RelationshipTarget::Index(3),
            kind: RelationshipKind::FootnoteReference,
        });

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(
            printed(&doc),
            [
                "Heading above",
                "table 1 on 1",
                "Code Operand Encoding",
                "table 0 on 1",
                "Footnote below"
            ]
        );
        assert_eq!(doc.relationships[0].source, 4);
        assert!(matches!(doc.relationships[0].target, RelationshipTarget::Index(2)));
    }

    #[test]
    fn a_table_without_a_read_line_goes_above_the_text_below_it() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("above", 720.0, 735.0));
        doc.push_element(line("below", 100.0, 115.0));
        doc.tables = vec![placed_table(400.0, 450.0, ROWS)];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["above", "table 0 on 1", "below"]);
    }

    /// Words of a table outside its box are prose that names them.
    #[test]
    fn a_line_outside_the_box_of_a_table_stays() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("Op Tuple NA ModRM", 720.0, 735.0));
        doc.tables = vec![placed_table(400.0, 450.0, "Op Tuple NA ModRM")];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["Op Tuple NA ModRM", "table 0 on 1"]);
    }

    /// The box of the table is wider than its grid, so the line runs on into words that no cell holds.
    #[test]
    fn a_line_with_words_that_the_cells_lack_stays_and_its_table_is_not_printed() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("Net revenue 120 135", 420.0, 435.0));
        doc.tables = vec![placed_table(400.0, 450.0, "Net revenue")];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["Net revenue 120 135"]);
    }

    /// "130" is near "120", but another line of the read holds "120".
    #[test]
    fn a_word_is_no_misread_of_a_cell_word_that_another_line_holds() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("Total 130", 435.0, 450.0));
        doc.push_element(line("120", 420.0, 435.0));
        doc.tables = vec![placed_table(400.0, 450.0, "Total 120")];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["Total 130", "120"]);
    }

    #[test]
    fn a_table_with_rows_in_text_that_it_does_not_claim_is_not_printed() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("Alpha 10", 435.0, 450.0));
        doc.push_element(line("Beta 20 Gamma 30", 300.0, 435.0));
        doc.tables = vec![placed_table(400.0, 450.0, "Alpha 10 Beta 20 Gamma 30")];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["Alpha 10", "Beta 20 Gamma 30"]);
    }

    /// The read missed "Gamma", and prose far below the table happens to use the word.
    #[test]
    fn prose_outside_the_box_does_not_hold_back_a_table_with_claimed_lines() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("Alpha 10 Beta", 420.0, 435.0));
        doc.push_element(line("the gamma rays", 100.0, 115.0));
        doc.tables = vec![placed_table(400.0, 450.0, "Alpha 10 Beta Gamma")];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["table 0 on 1", "the gamma rays"]);
    }

    #[test]
    fn a_line_with_a_misread_word_gives_way_to_its_table() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("Net revenue 12O 135", 420.0, 435.0));
        doc.tables = vec![placed_table(400.0, 450.0, "Net revenue 120 135")];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["table 0 on 1"]);
    }

    /// The read holds one row of the table in its place and, in a tall column that no table claims, most of
    /// the other words, but not all of them.
    #[test]
    fn a_table_that_the_read_holds_only_in_part_prints_in_place_of_its_lines() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("8.45 .7170 2.367983", 435.0, 450.0));
        doc.push_element(line("8.46 .7115 8.47 .7060", 300.0, 435.0));
        doc.tables = vec![placed_table(
            400.0,
            450.0,
            "8.45 .7170 2.367983 8.46 .7115 2.368166 8.47 .7060 2.368348",
        )];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["table 0 on 1", "8.46 .7115 8.47 .7060"]);
    }

    #[test]
    fn output_without_table_structure_keeps_the_table_and_the_line_with_an_unaccounted_word() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("8.45 .7170 2.367983", 435.0, 450.0));
        doc.push_element(line("8.46 .7115 coat", 420.0, 435.0));
        doc.tables = vec![placed_table(400.0, 450.0, "8.45 .7170 2.367983 8.46 .7115 2.368166")];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["table 0 on 1", "8.46 .7115 coat"]);
    }

    #[test]
    fn a_line_with_a_right_number_stays_beside_a_table_that_misreads_it() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("8.55 3397 491", 420.0, 435.0));
        doc.tables = vec![placed_table(400.0, 450.0, "8.55 .3307 491")];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["8.55 3397 491", "table 0 on 1"]);
    }

    #[test]
    fn a_line_with_a_number_that_differs_from_a_numeric_cell_stays_beside_the_table() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("349.8 491", 420.0, 435.0));
        doc.tables = vec![placed_table(400.0, 450.0, "340.8 491")];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["349.8 491", "table 0 on 1"]);
    }

    #[test]
    fn a_line_with_an_unaccounted_word_stays_beside_a_table_that_the_read_holds_only_in_part() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("8.45 .7170 2.367983", 435.0, 450.0));
        doc.push_element(line("8.46 .7115 coat", 420.0, 435.0));
        doc.tables = vec![placed_table(400.0, 450.0, "8.45 .7170 2.367983 8.46 .7115 2.368166")];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["table 0 on 1", "8.46 .7115 coat"]);
    }

    /// The text holds the words of one table, so it can stand in for only one of the two.
    #[test]
    fn words_of_the_read_stand_in_for_one_table_only() {
        let prose = format!("the flow values are {ROWS} in this part of the report");
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, prose.clone(), 0).with_page(1));
        doc.tables = vec![table(1, ROWS), table(1, ROWS)];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), [prose, "table 1 on 1".to_owned()]);
    }

    #[test]
    fn a_long_read_paragraph_loses_only_the_table_span() {
        let mut doc = InternalDocument::new("pdf");
        let mut paragraph =
            InternalElement::text(ElementKind::Paragraph, format!("Lead words {ROWS} tail words"), 0).with_page(1);
        paragraph.bbox = Some(BoundingBox {
            x0: 50.0,
            y0: 395.0,
            x1: 550.0,
            y1: 455.0,
        });
        doc.push_element(paragraph);
        doc.tables = vec![placed_table(400.0, 450.0, &format!("{ROWS} missed"))];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["Lead words", "table 0 on 1", "tail words"]);
    }

    #[test]
    fn words_that_the_table_does_not_hold_stay_when_its_paragraph_gives_way() {
        let mut doc = InternalDocument::new("pdf");
        let prose = "stray words beside the table stay printed once";
        doc.push_element(line("3.06 2489", 435.0, 450.0));
        doc.push_element(line(&format!("{ROWS} {prose}"), 420.0, 435.0));
        doc.tables = vec![placed_table(400.0, 450.0, ROWS)];

        print_tables(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["table 0 on 1", prose]);
    }

    /// The later injection appends the tables of a document that prints none.
    #[test]
    fn a_table_kept_as_text_is_not_appended_to_a_document_without_tables() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("Net revenue 120 135", 680.0, 695.0));
        doc.tables = vec![placed_table(400.0, 700.0, "Net revenue")];

        let withheld = print_tables(&mut doc, &reads(&[1]));
        crate::extractors::pdf::reconcile::inject_unrepresented_table_elements(&mut doc, true, &withheld, |_| {
            ElementSource::Native
        });

        assert_eq!(printed(&doc), ["Net revenue 120 135"]);
    }

    #[test]
    fn an_ocr_misread_digit_as_letter_is_a_misread_of_the_cell_word() {
        assert_eq!(misread_distance("bll", "b11"), Some(0));
        assert_eq!(misread_distance("bl2", "b12"), Some(0));
        assert_eq!(misread_distance("10", "70"), None);
    }
}
