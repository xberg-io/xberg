//! Fill native table cells whose glyphs were lost from the OCR read of the same page.

use super::super::native_routing::OcrRoutingState;
use super::super::unmapped_glyphs::is_lost_glyph;
use crate::types::Table;
use ahash::AHashMap;

/// The page's OCR text by one-indexed page number, preferring the accepted page read.
fn page_reads(routing: &OcrRoutingState) -> AHashMap<u32, String> {
    let mut reads = AHashMap::new();
    if let Some(results) = &routing.results_map {
        for (&page, text) in results {
            if !text.trim().is_empty() {
                reads.insert(page, text.clone());
            }
        }
    }
    if let Some(pages) = &routing.page_texts {
        for (index, text) in pages.iter().enumerate() {
            if !text.trim().is_empty() {
                reads.entry(index as u32 + 1).or_insert_with(|| text.clone());
            }
        }
    }
    if let Some(pages) = &routing.document_page_texts {
        for (index, text) in pages.iter().enumerate() {
            if !text.trim().is_empty() {
                reads.entry(index as u32 + 1).or_insert_with(|| text.clone());
            }
        }
    }
    reads
}

/// A token as token matching sees it: lowercase letters and digits only. ~keep
fn comparable(token: &str) -> String {
    let joined: String = token
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if joined.is_empty() {
        token.trim().to_lowercase()
    } else {
        joined
    }
}

fn stripped(token: &str) -> String {
    token.chars().filter(|c| !is_lost_glyph(*c)).collect()
}

/// OCR confusions of digits for letters in a token: `B11` is read `Bll`, `10` as `lO`. ~keep
fn confusable_digits(token: &str) -> String {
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

/// Whether two clean tokens are equal, equal after OCR digit/letter confusion, or one OCR-like
/// edit apart. ~keep
fn close_enough(left: &str, right: &str) -> (bool, bool) {
    let left = comparable(left);
    let right = comparable(right);
    if left == right {
        return (true, true);
    }
    let has_digit = left.chars().chain(right.chars()).any(|c| c.is_ascii_digit());
    let (left, right) = if has_digit {
        (confusable_digits(&left), confusable_digits(&right))
    } else {
        (left, right)
    };
    if left == right {
        return (true, false);
    }
    let longest = left.chars().count().max(right.chars().count());
    let distance = strsim::levenshtein(&left, &right);
    (distance <= (longest / 4).max(1), false)
}

/// For one native row of tokens, the OCR row tokens that replace its lost glyphs, if a line matches
/// the row's structure and clean tokens. ~keep
fn matching_read_tokens<'a>(native: &[(&str, usize)], lines: &[Vec<&'a str>]) -> Option<Vec<&'a str>> {
    let clean: Vec<(usize, &str)> = native
        .iter()
        .enumerate()
        .filter(|(_, (token, _))| !token.chars().any(is_lost_glyph))
        .map(|(at, (token, _))| (at, *token))
        .collect();
    let damaged: Vec<usize> = native
        .iter()
        .enumerate()
        .filter(|(_, (token, _))| token.chars().any(is_lost_glyph))
        .map(|(at, _)| at)
        .collect();
    if damaged.is_empty() {
        return None;
    }
    let mut best: Option<(i32, Vec<&'a str>)> = None;
    for line in lines {
        if line.len() != native.len() {
            continue;
        }
        let mut score = 0i32;
        let mut matched_clean = 0usize;
        let mut rejected = false;
        for &(at, want) in &clean {
            let (acceptable, exact) = close_enough(want, line[at]);
            if acceptable {
                matched_clean += 1;
                score += if exact { 4 } else { 2 };
            } else {
                rejected = true;
                break;
            }
        }
        if rejected || matched_clean < clean.len().saturating_sub(1) {
            continue;
        }
        let mut improved = 0usize;
        for &at in &damaged {
            let candidate = line[at];
            if !candidate.is_empty()
                && stripped(native[at].0) != candidate
                && (comparable(&stripped(native[at].0)) != comparable(candidate) || stripped(native[at].0) != candidate)
            {
                improved += 1;
                score += 3;
            }
        }
        if improved == 0 {
            continue;
        }
        if best.as_ref().is_none_or(|(best_score, _)| score > *best_score) {
            best = Some((score, line.clone()));
        }
    }
    best.map(|(_, tokens)| tokens)
}

/// For a row whose cells take more than one line, match the row's clean tokens across the OCR lines
/// that hold them, and give the damaged tokens the remaining OCR words. A cell with two lines puts
/// its first word on the row's first OCR line and its rest on the following line, so the line's
/// token count differs from the flattened row. ~keep
fn matching_wrapped_read_tokens(native: &[(&str, usize)], lines: &[Vec<&str>]) -> Option<Vec<String>> {
    if !native.windows(2).any(|pair| pair[0].1 == pair[1].1) {
        return None;
    }
    let damaged: Vec<usize> = native
        .iter()
        .enumerate()
        .filter(|(_, (token, _))| token.chars().any(is_lost_glyph))
        .map(|(at, _)| at)
        .collect();
    if damaged.is_empty() {
        return None;
    }
    for start in 0..lines.len() {
        let mut window: Vec<&str> = Vec::new();
        for line in &lines[start..] {
            window.extend_from_slice(line);
            if window.len() < native.len() {
                continue;
            }
            if window.len() > native.len() {
                break;
            }
            let Some(replacement) = align_wrapped_window(native, &window, &damaged) else {
                break;
            };
            return Some(replacement);
        }
    }
    None
}

fn align_wrapped_window(native: &[(&str, usize)], window: &[&str], damaged: &[usize]) -> Option<Vec<String>> {
    let mut used = vec![false; window.len()];
    let mut replacement: Vec<String> = native.iter().map(|(token, _)| (*token).to_string()).collect();
    for (at, (token, _)) in native.iter().enumerate() {
        if token.chars().any(is_lost_glyph) {
            continue;
        }
        let (candidate_at, candidate) = window
            .iter()
            .enumerate()
            .filter(|(index, candidate)| !used[*index] && close_enough(token, candidate).0)
            .min_by_key(|(index, candidate)| {
                let exact = close_enough(token, candidate).1;
                (usize::from(!exact), index.abs_diff(at))
            })?;
        used[candidate_at] = true;
        replacement[at] = (*candidate).to_string();
    }
    let leftover: Vec<(usize, &str)> = window
        .iter()
        .enumerate()
        .filter(|(index, _)| !used[*index])
        .map(|(index, token)| (index, *token))
        .collect();
    if leftover.len() != damaged.len() {
        return None;
    }
    let mut leftover_used = vec![false; leftover.len()];
    for &at in damaged {
        let old = stripped(native[at].0);
        let (found_at, (_, candidate)) = leftover
            .iter()
            .enumerate()
            .filter(|(index, (_, candidate))| {
                !leftover_used[*index] && !candidate.is_empty() && old != *candidate && close_enough(&old, candidate).0
            })
            .min_by_key(|(index, (_, candidate))| {
                let exact = close_enough(&old, candidate).1;
                (usize::from(!exact), index.abs_diff(at))
            })?;
        leftover_used[found_at] = true;
        replacement[at] = (*candidate).to_string();
    }
    Some(replacement)
}

fn repair_table(table: &mut Table, reads: &AHashMap<u32, String>) {
    if !table.cells.iter().flatten().any(|cell| cell.chars().any(is_lost_glyph)) {
        return;
    }
    let Some(text) = reads.get(&table.page_number) else {
        return;
    };
    let lines: Vec<Vec<&str>> = text
        .lines()
        .map(|line| line.split_whitespace().collect())
        .filter(|line: &Vec<&str>| !line.is_empty())
        .collect();
    let mut changed = false;
    for row in &mut table.cells {
        if !row.iter().any(|cell| cell.chars().any(is_lost_glyph)) {
            continue;
        }
        let tokens: Vec<(&str, usize)> = row
            .iter()
            .enumerate()
            .flat_map(|(cell, text)| text.split_whitespace().map(move |token| (token, cell)))
            .collect();
        let replacement: Vec<String> = if let Some(line) = matching_read_tokens(&tokens, &lines) {
            line.into_iter().map(str::to_string).collect()
        } else if let Some(wrapped) = matching_wrapped_read_tokens(&tokens, &lines) {
            wrapped
        } else {
            continue;
        };
        let updates: Vec<(usize, String)> = row
            .iter()
            .enumerate()
            .filter(|(_, cell)| cell.chars().any(is_lost_glyph))
            .map(|(cell_index, _)| {
                let cells_tokens: Vec<String> = tokens
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, index))| *index == cell_index)
                    .map(|(at, _)| replacement[at].clone())
                    .collect();
                (cell_index, cells_tokens.join(" "))
            })
            .collect();
        for (cell_index, text) in updates {
            row[cell_index] = text;
            changed = true;
        }
    }
    if changed {
        // Byte offsets in cell annotations index the old text. ~keep
        table.cell_annotations.clear();
    }
}

/// Repair the native tables of pages whose OCR read recovered cells with lost glyphs. ~keep
pub(super) fn repair_tables_from_reads(tables: &mut [Table], document_tables: &mut [Table], routing: &OcrRoutingState) {
    let reads = page_reads(routing);
    if reads.is_empty() {
        return;
    }
    for table in tables.iter_mut().chain(document_tables.iter_mut()) {
        repair_table(table, &reads);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(cells: Vec<Vec<&str>>) -> Table {
        Table {
            cells: cells
                .into_iter()
                .map(|row| row.into_iter().map(str::to_string).collect())
                .collect(),
            page_number: 1,
            ..Default::default()
        }
    }

    #[test]
    fn repairs_lost_table_digits_and_signs_from_the_ocr_read() {
        let mut tables = vec![table(vec![
            vec!["Item", "Shelf", "Team", "Amount"],
            vec!["valves", "B10", "Harbour", "\u{FFFD}10.50"],
            vec!["bearings", "B11", "Granite", "41.7\u{FFFD}"],
            vec!["filters", "B12", "Willow", "\u{FFFD}12.50"],
            vec!["ladders", "B13", "Falcon", "\u{FFFD}"],
            vec!["engines", "B14", "Juniper", "\u{FFFD}"],
        ])];
        let read = "Item Shelf Team Amount\n\
                    valves B10 Harbour 110.50\n\
                    bearings Bll Granite 41.78\n\
                    filters B12 Willow 12.50\n\
                    filters Bl2 Willow -12.50\n\
                    ladders B13 Falcon 4\n\
                    engines B14 Juniper\n";
        let routing = OcrRoutingState {
            results_map: Some(ahash::AHashMap::from([(1u32, read.to_string())])),
            ..Default::default()
        };
        repair_tables_from_reads(&mut tables, &mut [], &routing);
        assert_eq!(
            tables[0].cells,
            vec![
                vec!["Item", "Shelf", "Team", "Amount"],
                vec!["valves", "B10", "Harbour", "110.50"],
                vec!["bearings", "B11", "Granite", "41.78"],
                vec!["filters", "B12", "Willow", "-12.50"],
                vec!["ladders", "B13", "Falcon", "4"],
                vec!["engines", "B14", "Juniper", "\u{FFFD}"],
            ]
        );
    }

    #[test]
    fn repairs_a_row_whose_two_line_cell_wraps_onto_a_following_ocr_line() {
        let mut tables = vec![table(vec![
            vec!["Item", "Shelf", "Team", "Amount"],
            vec!["hydraulic valves", "B10", "Harbour", "30.7\u{FFFD}"],
            vec!["ceramic bearings", "B11", "Granite", "41.7\u{FFFD}"],
            vec!["diesel engines", "B14", "Juniper", "74.7\u{FFFD}"],
        ])];
        let read = "Item Shelf Team Amount\n\
                    hydraulic B10 Harbour 30.71\n\
                    valves\n\
                    ceramic B11 Granite 41.78\n\
                    bearings\n\
                    diesel B14 Juniper 74.72\n\
                    engines\n";
        let routing = OcrRoutingState {
            results_map: Some(ahash::AHashMap::from([(1u32, read.to_string())])),
            ..Default::default()
        };
        repair_tables_from_reads(&mut tables, &mut [], &routing);
        assert_eq!(
            tables[0].cells,
            vec![
                vec!["Item", "Shelf", "Team", "Amount"],
                vec!["hydraulic valves", "B10", "Harbour", "30.71"],
                vec!["ceramic bearings", "B11", "Granite", "41.78"],
                vec!["diesel engines", "B14", "Juniper", "74.72"],
            ]
        );
    }

    #[test]
    fn leaves_a_table_without_lost_glyphs_alone() {
        let cells = vec![
            vec![
                "Item".to_string(),
                "Shelf".to_string(),
                "Team".to_string(),
                "Amount".to_string(),
            ],
            vec![
                "valves".to_string(),
                "B10".to_string(),
                "Harbour".to_string(),
                "12.50".to_string(),
            ],
        ];
        let mut tables = vec![Table {
            cells: cells.clone(),
            page_number: 1,
            ..Default::default()
        }];
        let routing = OcrRoutingState {
            results_map: Some(ahash::AHashMap::from([(1u32, "valves B10 Harbour 12.50".to_string())])),
            ..Default::default()
        };
        repair_tables_from_reads(&mut tables, &mut [], &routing);
        assert_eq!(tables[0].cells, cells);
    }
}
