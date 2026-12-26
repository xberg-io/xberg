/// Keep the accepted transcript's bytes outside complete, typed table blocks. ~keep
pub(super) fn render_transcript_tables_as_plain(
    accepted: &str,
    document: &crate::types::internal::InternalDocument,
    page: u32,
) -> Option<String> {
    let mut groups = ahash::AHashMap::<_, TranscriptTableGroup>::new();
    let blocks: Vec<_> = top_level_table_ranges(accepted)
        .into_iter()
        .map(|range| {
            let key = fallback_table_key(&accepted[range.clone()]);
            groups.entry(key.clone()).or_default().source_count += 1;
            (range, key)
        })
        .collect();
    record_typed_table_occurrences(accepted, document, page, &mut groups);
    splice_unambiguous_tables(
        accepted,
        blocks,
        &groups,
        &TableOwnedLines::of(accepted, document, page),
    )
}

/// The transcript can hold the lines of a table twice: as the table and as the read's text lines, which
/// page assembly drops because the table covers them. Such a line has all its words in the page's tables,
/// and no element of the page carries it. ~keep
struct TableOwnedLines<'a> {
    cell_words: ahash::AHashSet<&'a str>,
    element_words: String,
}

impl<'a> TableOwnedLines<'a> {
    /// The most bytes that one page may search for its lines.
    const MAX_SEARCH_BYTES: usize = 64 * 1024 * 1024;

    fn of(accepted: &str, document: &'a crate::types::internal::InternalDocument, page: u32) -> Self {
        let mut element_words = String::from(" ");
        for element in &document.elements {
            if element.page.is_none_or(|element_page| element_page == page) {
                push_spaced_words(&element.text, &mut element_words);
            }
        }
        let within_budget = accepted
            .lines()
            .count()
            .checked_mul(element_words.len())
            .is_some_and(|bytes| bytes <= Self::MAX_SEARCH_BYTES);
        let tables = document
            .tables
            .iter()
            .filter(|table| within_budget && table.page_number == page);
        Self {
            cell_words: tables
                .flat_map(|table| table.cells.iter().flatten())
                .flat_map(|cell| cell.split_whitespace())
                .collect(),
            element_words,
        }
    }

    fn holds(&self, line: &str) -> bool {
        if self.cell_words.is_empty() || line.trim().is_empty() {
            return false;
        }
        let words = markdown_plain_words(line);
        if words.is_empty() || !words.iter().all(|word| self.cell_words.contains(word.as_str())) {
            return false;
        }
        let mut spaced = String::from(" ");
        push_spaced_words(&words.join(" "), &mut spaced);
        !self.element_words.contains(&spaced)
    }

    /// `prose` without the lines that only repeat the page's tables.
    fn without_repeats(&self, prose: &str) -> String {
        let mut kept = String::with_capacity(prose.len());
        let mut dropped = false;
        for line in prose.split_inclusive('\n') {
            if self.holds(line) {
                dropped = true;
            } else if !(dropped && line.trim().is_empty() && (kept.trim().is_empty() || kept.ends_with("\n\n"))) {
                kept.push_str(line);
                dropped &= line.trim().is_empty();
            }
        }
        kept
    }
}

fn push_spaced_words(text: &str, words: &mut String) {
    for word in text.split_whitespace() {
        words.push_str(word);
        words.push(' ');
    }
}

/// Plain-text words of the accepted Markdown transcript, without inline markup.
fn markdown_plain_words(markdown: &str) -> Vec<String> {
    use pulldown_cmark::{Event, Options, Parser};

    let mut words = Vec::new();
    let mut word = String::new();
    for event in Parser::new_ext(markdown, Options::ENABLE_TABLES) {
        match event {
            Event::Text(text) | Event::Code(text) => push_plain_text(&text, &mut word, &mut words),
            Event::SoftBreak | Event::HardBreak => flush_plain_word(&mut word, &mut words),
            Event::Start(tag) if is_markdown_boundary(tag.to_end()) => flush_plain_word(&mut word, &mut words),
            Event::End(tag) if is_markdown_boundary(tag) => flush_plain_word(&mut word, &mut words),
            _ => {}
        }
    }
    flush_plain_word(&mut word, &mut words);
    words
}

fn push_plain_text(text: &str, word: &mut String, words: &mut Vec<String>) {
    for character in text.chars() {
        if character.is_whitespace() {
            flush_plain_word(word, words);
        } else {
            word.push(character);
        }
    }
}

fn flush_plain_word(word: &mut String, words: &mut Vec<String>) {
    if !word.is_empty() {
        words.push(std::mem::take(word));
    }
}

fn is_markdown_boundary(tag: pulldown_cmark::TagEnd) -> bool {
    use pulldown_cmark::TagEnd;
    !matches!(
        tag,
        TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Superscript
            | TagEnd::Subscript
            | TagEnd::Link
            | TagEnd::Image
    )
}

/// Lines of a page element inside a table's rectangle whose text the accepted transcript lacks.
/// A table's dropped leading caption (or another line its cells lost) stays in the page elements
/// but is absent from the transcript; the Plain fallback prints a line from the top of the table
/// before that table's rows, and any other line after them, so they are not silently lost.
fn element_lines_missing_from_transcript(
    accepted: &str,
    document: &crate::types::internal::InternalDocument,
    page: u32,
) -> ahash::AHashMap<u32, LostTableLines> {
    let accepted_words = markdown_plain_words(accepted);
    let mut captions = ahash::AHashMap::<u32, LostTableLines>::new();
    for (index, table) in document.tables.iter().enumerate() {
        if table.page_number != page {
            continue;
        }
        let Some(bbox) = table.bounding_box else {
            continue;
        };
        let rows: Vec<Vec<&str>> = table
            .cells
            .iter()
            .map(|row| row.iter().flat_map(|cell| cell.split_whitespace()).collect())
            .collect();
        let mut lost = LostTableLines::default();
        for (line, leads) in contained_element_lines(document, page, bbox) {
            if line_is_missing(&line, &rows, &accepted_words) {
                let place = if leads { &mut lost.before } else { &mut lost.after };
                place.push(line);
            }
        }
        if (!lost.before.is_empty() || !lost.after.is_empty())
            && let Ok(table_index) = u32::try_from(index)
        {
            captions.insert(table_index, lost);
        }
    }
    captions
}

/// Lines inside a table's rectangle that neither its rows nor the transcript hold. ~keep
#[derive(Clone, Default)]
struct LostTableLines {
    before: Vec<String>,
    after: Vec<String>,
}

/// How far below the top of a table, in heights of its own line, a dropped caption row can sit: the
/// caption and the blank space around it. A line further down belongs to the body. ~keep
const LEADING_LINE_HEIGHTS: f64 = 5.0;

/// Nonempty text lines of page elements whose boxes lie inside `table_bbox`, and whether each sits at
/// the top of the table.
fn contained_element_lines(
    document: &crate::types::internal::InternalDocument,
    page: u32,
    table_bbox: crate::types::BoundingBox,
) -> Vec<(String, bool)> {
    use crate::types::internal::ElementKind;

    let mut lines = Vec::new();
    for element in &document.elements {
        if element.page.is_some_and(|element_page| element_page != page)
            || matches!(
                element.kind,
                ElementKind::Table { .. } | ElementKind::Image { .. } | ElementKind::PageBreak
            )
        {
            continue;
        }
        let Some(element_bbox) = element.bbox else {
            continue;
        };
        if !table_contains_bbox(table_bbox, element_bbox) {
            continue;
        }
        let line_height = (element_bbox.y1 - element_bbox.y0) / element.text.lines().count().max(1) as f64;
        let leads = table_bbox.y1 - element_bbox.y1 <= line_height * LEADING_LINE_HEIGHTS;
        lines.extend(
            element
                .text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| (line.to_owned(), leads)),
        );
    }
    lines
}

fn table_contains_bbox(table: crate::types::BoundingBox, element: crate::types::BoundingBox) -> bool {
    const CONTAINMENT_TOLERANCE_PT: f64 = 1.0;
    element.x0 >= table.x0 - CONTAINMENT_TOLERANCE_PT
        && element.x1 <= table.x1 + CONTAINMENT_TOLERANCE_PT
        && element.y0 >= table.y0 - CONTAINMENT_TOLERANCE_PT
        && element.y1 <= table.y1 + CONTAINMENT_TOLERANCE_PT
}

fn line_is_missing(line: &str, rows: &[Vec<&str>], accepted_words: &[String]) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    !rows.iter().any(|row| row.as_slice() == words.as_slice())
        && !accepted_words
            .windows(words.len())
            .any(|window| window.iter().map(String::as_str).eq(words.iter().copied()))
}

type TableCells = Vec<Vec<String>>;

#[derive(Clone, Eq, Hash, PartialEq)]
enum TableKey {
    Cells(TableCells),
    Exact(String),
}

#[derive(Default)]
struct TranscriptTableGroup {
    source_count: usize,
    typed_count: usize,
    rows: Option<String>,
    captions: Vec<LostTableLines>,
    ambiguous: bool,
}

fn record_typed_table_occurrences(
    accepted: &str,
    document: &crate::types::internal::InternalDocument,
    page: u32,
    groups: &mut ahash::AHashMap<TableKey, TranscriptTableGroup>,
) {
    use crate::rendering::common::{render_headerless_table_markdown, render_table_markdown, render_table_plain};
    use crate::types::internal::ElementKind;

    let mut captions = element_lines_missing_from_transcript(accepted, document, page);
    let mut seen = ahash::AHashSet::new();
    for element in &document.elements {
        let ElementKind::Table { table_index } = element.kind else {
            continue;
        };
        let Some(table) = document.tables.get(table_index as usize) else {
            continue;
        };
        if element.page != Some(page) || table.page_number != page || !seen.insert(table_index) {
            continue;
        }
        let headed = render_table_markdown(&table.cells);
        let headerless = render_headerless_table_markdown(&table.cells);
        let headed = fallback_table_key(&headed);
        let headerless = fallback_table_key(&headerless);
        let has_headed = groups.contains_key(&headed);
        let has_headerless = groups.contains_key(&headerless);
        if !has_headed && !has_headerless {
            continue;
        }
        let rows = render_table_plain(&table.cells);
        if rows.trim().is_empty() {
            continue;
        }
        let caption = captions.remove(&table_index).unwrap_or_default();
        if let Some(group) = groups.get_mut(&headed) {
            group.record(&rows, caption.clone(), has_headerless && headed != headerless);
        }
        if headed != headerless
            && let Some(group) = groups.get_mut(&headerless)
        {
            group.record(&rows, caption, has_headed);
        }
    }
}

impl TranscriptTableGroup {
    fn record(&mut self, rows: &str, caption: LostTableLines, competing_source: bool) {
        self.typed_count += 1;
        self.ambiguous |= competing_source || self.rows.as_deref().is_some_and(|prior| prior != rows);
        if self.rows.is_none() {
            self.rows = Some(rows.to_owned());
        }
        self.captions.push(caption);
    }
}

fn fallback_table_key(source: &str) -> TableKey {
    let mut cells = transcript_table_key(source);
    let Some(columns) = cells.first().map(Vec::len) else {
        return TableKey::Exact(source.trim().to_owned());
    };
    // ~keep The shared writer can emit even-parity escaped pipes. Exact source
    // identity is required when the raw row delimiters disagree with the GFM header.
    let separator_columns = source
        .lines()
        .nth(1)
        .map(|row| row.trim().trim_matches('|').split('|').count());
    if separator_columns != Some(columns) || cells.iter().any(|row| row.len() > columns) {
        return TableKey::Exact(source.trim().to_owned());
    }
    for row in &mut cells {
        row.resize(columns, String::new());
    }
    TableKey::Cells(cells)
}

fn transcript_table_key(source: &str) -> TableCells {
    source
        .lines()
        .enumerate()
        .filter(|(index, _)| *index != 1)
        .map(|(_, row)| {
            let row = row.trim();
            let row = row.strip_prefix('|').unwrap_or(row);
            let mut cells = Vec::new();
            let mut start = 0;
            for (index, _) in row
                .match_indices('|')
                .filter(|&(index, _)| is_cell_delimiter(row, index))
            {
                cells.push(row[start..index].trim().to_owned());
                start = index + 1;
            }
            if start < row.len() || cells.is_empty() {
                cells.push(row[start..].trim().to_owned());
            }
            cells
        })
        .collect()
}

fn top_level_table_ranges(accepted: &str) -> Vec<std::ops::Range<usize>> {
    use pulldown_cmark::{Event, Options, Parser, Tag};

    let mut ranges = Vec::new();
    let mut depth = 0;
    for (event, range) in Parser::new_ext(accepted, Options::ENABLE_TABLES).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                if depth == 0 && matches!(tag, Tag::Table(_)) {
                    ranges.push(range);
                }
                depth += 1;
            }
            Event::End(_) => depth -= 1,
            _ => {}
        }
    }
    ranges
}

fn splice_unambiguous_tables(
    accepted: &str,
    blocks: Vec<(std::ops::Range<usize>, TableKey)>,
    groups: &ahash::AHashMap<TableKey, TranscriptTableGroup>,
    owned: &TableOwnedLines<'_>,
) -> Option<String> {
    let mut plain = String::new();
    let mut offset = 0;
    let mut orders = ahash::AHashMap::<TableKey, usize>::new();
    for (range, key) in blocks {
        let order = orders.get(&key).copied().unwrap_or(0);
        orders.insert(key.clone(), order + 1);
        let group = &groups[&key];
        let Some(rows) = group.rows.as_deref() else {
            continue;
        };
        if group.ambiguous || group.source_count != group.typed_count {
            continue;
        }
        let mut rendered = String::new();
        if let Some(lost) = group.captions.get(order) {
            for line in &lost.before {
                rendered.push_str(line);
                rendered.push('\n');
            }
            rendered.push_str(rows);
            if !lost.after.is_empty() {
                rendered.truncate(rendered.trim_end_matches('\n').len());
                rendered.push_str("\n\n");
                rendered.push_str(&lost.after.join("\n"));
            }
        } else {
            rendered.push_str(rows);
        }
        let source = &accepted[range.clone()];
        let body = source.trim_end_matches(['\r', '\n']);
        plain.push_str(&owned.without_repeats(&accepted[offset..range.start]));
        plain.push_str(rendered.strip_suffix('\n').unwrap_or(&rendered));
        plain.push_str(&source[body.len()..]);
        offset = range.end;
    }
    if offset == 0 {
        return None;
    }
    plain.push_str(&owned.without_repeats(&accepted[offset..]));
    Some(plain)
}

pub(super) fn source_table_has_cells(source: &str, cells: &[Vec<String>]) -> bool {
    // ~keep Verify every source cell before relying on the typed table. GFM can omit excess
    // cells from its events, and a source <br> can represent either a line break or literal text.
    // ~keep The shared writer copies existing backslashes when escaping a cell pipe.
    // Its full serialization proves those cells even when the pipe has even parity.
    if source.trim() == crate::rendering::common::render_table_markdown(cells).trim() {
        return true;
    }
    let columns = cells.iter().map(Vec::len).max().unwrap_or(0);
    let key = transcript_table_key(source);
    key.len() == cells.len()
        && key.iter().zip(cells).all(|(source_row, typed_row)| {
            source_row.len() <= columns
                && (0..columns).all(|column| {
                    let mut encoded = String::new();
                    if let Some(cell) = typed_row.get(column) {
                        crate::rendering::common::push_escaped_cell(&mut encoded, cell);
                    }
                    source_row.get(column).map_or("", String::as_str) == encoded.trim()
                })
        })
}

fn is_cell_delimiter(row: &str, index: usize) -> bool {
    row.as_bytes()[..index]
        .iter()
        .rev()
        .take_while(|&&byte| byte == b'\\')
        .count()
        .is_multiple_of(2)
}
