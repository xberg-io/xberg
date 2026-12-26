//! Heading extraction for Markdown chunk metadata.
//!
//! Parses markdown text to build a heading map, then resolves
//! which headings a chunk falls under based on its byte offset.

use super::boundaries::PageIndex;
use crate::types::{HeadingContext, HeadingLevel, PageBoundary};
use pulldown_cmark::{Event, Options, Parser, TagEnd};

/// An entry in the heading map: `(byte_offset, level, text)`.
type HeadingEntry = (usize, u8, String);

/// Build a heading map from markdown text.
///
/// Entries are `(byte_offset, level, heading_text)` in document order.
pub(crate) fn build_heading_map(markdown: &str) -> HeadingMap {
    let parser = Parser::new_ext(markdown, Options::all());
    let mut headings = Vec::new();
    let mut line_ends = Vec::new();
    let mut current_heading: Option<(usize, u8)> = None;
    let mut heading_text = String::new();

    for (event, range) in parser.into_offset_iter() {
        match event {
            Event::Start(pulldown_cmark::Tag::Heading { level, .. }) => {
                current_heading = Some((range.start, heading_level_to_u8(level)));
                heading_text.clear();
            }
            Event::Text(text) if current_heading.is_some() => {
                heading_text.push_str(&text);
            }
            Event::Code(code) if current_heading.is_some() => {
                heading_text.push_str(&code);
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some((offset, level)) = current_heading.take() {
                    headings.push((offset, level, heading_text.clone()));
                    line_ends.push(range.end);
                }
            }
            _ => {}
        }
    }
    HeadingMap {
        ends: line_ends,
        ..HeadingMap::new(headings)
    }
}

/// Build a heading map from a rendering other than the chunked text. Its offsets are not
/// comparable with page boundaries beyond where each heading starts.
pub(crate) fn build_foreign_heading_map(markdown: &str) -> HeadingMap {
    let map = build_heading_map(markdown);
    HeadingMap::new(map.entries)
}

/// Build a heading map from the `(start, end, level)` byte ranges of the headings in `text`.
pub(crate) fn build_span_heading_map(text: &str, spans: impl Iterator<Item = (usize, usize, u8)>) -> HeadingMap {
    let mut entries = Vec::new();
    let mut ends = Vec::new();
    for (start, end, level) in spans {
        if let Some(heading) = text.get(start..end) {
            entries.push((start, level, without_note_markers(heading).to_string()));
            ends.push(end);
        }
    }
    HeadingMap {
        ends,
        ..HeadingMap::new(entries)
    }
}

/// `heading` without the `[^1]` note markers the plain rendering appends to it. A heading read
/// from Markdown has none in its text.
fn without_note_markers(mut heading: &str) -> &str {
    while let Some((before, number)) = heading.strip_suffix(']').and_then(|rest| rest.rsplit_once("[^")) {
        if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            break;
        }
        heading = before;
    }
    heading
}

/// Longest stretch of a chunk's first line searched for in the heading source.
const ALIGN_LEAD_BYTES: usize = 48;

/// Shortest first line trusted as an anchor; shorter ones ("1.", "Total") repeat across a page.
const ALIGN_MIN_LEAD_BYTES: usize = 12;

/// Farthest a found anchor may lie from the proportional estimate before it is taken for a repeat.
const ALIGN_MAX_DRIFT_BYTES: usize = 16 * 1024;

/// Maps byte offsets of a chunked plain text into the Markdown rendering holding its headings.
///
/// Both texts are cut into the same pages. A plain offset lands in its page's window of the
/// rendering at the chunk's own first line when that line is found there, and at the same distance
/// from the window start otherwise, clamped to the window. Chunks must be mapped in order.
pub(crate) struct HeadingAlignment<'a> {
    markdown: &'a str,
    plain_windows: Vec<(usize, usize)>,
    markdown_windows: Vec<(usize, usize)>,
    window: usize,
    cursor: usize,
}

impl<'a> HeadingAlignment<'a> {
    /// `None` when the two texts are not cut into the same pages, so no offset can be mapped:
    /// one has boundaries and the other has not, or their page numbers differ.
    pub(crate) fn new(
        plain_len: usize,
        plain_pages: Option<&[PageBoundary]>,
        markdown: &'a str,
        markdown_pages: Option<&[PageBoundary]>,
    ) -> Option<Self> {
        let windows = |pages: &[PageBoundary]| pages.iter().map(|b| (b.byte_start, b.byte_end)).collect::<Vec<_>>();
        let (plain_windows, markdown_windows) = match (plain_pages, markdown_pages) {
            (None, None) => (vec![(0, plain_len)], vec![(0, markdown.len())]),
            (Some(plain), Some(md))
                if !plain.is_empty()
                    && plain.len() == md.len()
                    && plain.iter().zip(md).all(|(a, b)| a.page_number == b.page_number) =>
            {
                (windows(plain), windows(md))
            }
            _ => return None,
        };
        Some(Self {
            markdown,
            plain_windows,
            markdown_windows,
            window: usize::MAX,
            cursor: 0,
        })
    }

    pub(crate) fn markdown_offset(&mut self, byte_start: usize, content: &str) -> usize {
        let index = window_index(&self.plain_windows, byte_start);
        let (plain_start, _) = self.plain_windows[index];
        let (start, end) = self.markdown_windows[index];
        let end = end.min(self.markdown.len());
        let start = start.min(end);
        if index != self.window {
            self.window = index;
            self.cursor = start;
        }
        let estimate = (start + byte_start.saturating_sub(plain_start)).min(end);
        let first_line = content.trim_start().lines().next().unwrap_or("").trim();
        let lead = &first_line[..first_line.floor_char_boundary(ALIGN_LEAD_BYTES)];
        if lead.len() >= ALIGN_MIN_LEAD_BYTES {
            let mut from = self.cursor.max(estimate.saturating_sub(ALIGN_MAX_DRIFT_BYTES)).min(end);
            while !self.markdown.is_char_boundary(from) {
                from += 1;
            }
            let mut to = (estimate + ALIGN_MAX_DRIFT_BYTES + lead.len()).min(end);
            while !self.markdown.is_char_boundary(to) {
                to -= 1;
            }
            // Take the occurrence closest to the estimate: the line may already appear earlier,
            // as a heading repeated from the prose or an image alt, and the first match in the
            // window would anchor the chunk before its own heading (#4684).
            let nearest = self
                .markdown
                .get(from..to)
                .into_iter()
                .flat_map(|window| window.match_indices(lead))
                .map(|(found, _)| from + found)
                .filter(|&at| at.abs_diff(estimate) <= ALIGN_MAX_DRIFT_BYTES)
                .min_by_key(|&at| at.abs_diff(estimate));
            if let Some(at) = nearest {
                // Past the anchor's first character: a repeated first line is the next
                // occurrence, not this one again.
                self.cursor = at + self.markdown[at..].chars().next().map_or(0, char::len_utf8);
                return at;
            }
        }
        estimate
    }
}

/// Index of the window holding `offset`, else of the closest one starting before it.
fn window_index(windows: &[(usize, usize)], offset: usize) -> usize {
    let containing = windows.partition_point(|&(_, end)| end <= offset);
    if windows.get(containing).is_some_and(|&(start, _)| start <= offset) {
        return containing;
    }
    windows.partition_point(|&(start, _)| start <= offset).saturating_sub(1)
}

/// Heading entries plus, for each, the index of its nearest preceding heading of a strictly
/// shallower level. Following those links from any heading yields exactly the open
/// h1 > h2 > ... stack at that point, so resolving a chunk costs O(depth) instead of a
/// walk over every earlier heading.
pub(crate) struct HeadingMap {
    entries: Vec<HeadingEntry>,
    parents: Vec<Option<usize>>,
    /// Byte offset where each heading ends.
    ends: Vec<usize>,
}

impl HeadingMap {
    pub(crate) fn new(entries: Vec<HeadingEntry>) -> Self {
        let mut parents = Vec::with_capacity(entries.len());
        let mut open: Vec<usize> = Vec::new();
        for (index, &(_, level, _)) in entries.iter().enumerate() {
            while open.last().is_some_and(|&top| entries[top].1 >= level) {
                open.pop();
            }
            parents.push(open.last().copied());
            open.push(index);
        }
        let ends = entries.iter().map(|&(offset, _, _)| offset).collect();
        Self { entries, parents, ends }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

// Heading entries this thread visited while resolving contexts, so a test can bound resolution work without
// timing it. ~keep
#[cfg(test)]
thread_local! {
    static HEADING_ENTRIES_VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Resolve the heading context for a chunk at the given byte offset.
///
/// Finds the headings that precede `byte_start` and builds a proper hierarchy stack
/// (h1 > h2 > h3, etc.).
///
/// When `page_boundaries` is provided, heading context is scoped to the page the
/// chunk starts on: headings declared on an *earlier* page are excluded from the
/// stack (#1289). Without this, a heading detected once (e.g. a document title on
/// page 1) would keep leaking into every later chunk for the rest of the combined
/// text — including onto pages belonging to an entirely different, concatenated
/// document that happens to carry no heading of its own. Headings declared on the
/// same page as the chunk still build the usual nested hierarchy. When
/// `page_boundaries` is `None` or empty (or the offset falls in no boundary), the
/// heading map is walked unrestricted, matching the pre-#1289 behavior.
pub(crate) fn resolve_heading_context(
    byte_start: usize,
    heading_map: &HeadingMap,
    pages: Option<&PageIndex<'_>>,
) -> Option<HeadingContext> {
    let entries = &heading_map.entries;

    let preceding = entries.partition_point(|&(offset, _, _)| offset <= byte_start);
    // A chunk that starts in a heading line holding the start of the next page, as when the page
    // was located by the heading's text behind its `# `, opens that page (#4359). ~keep
    let page_start = pages.and_then(|pages| {
        preceding
            .checked_sub(1)
            .map(|index| heading_map.ends[index])
            .and_then(|line_end| pages.page_start_inside(byte_start, line_end))
            .or_else(|| pages.page_start(byte_start))
    });
    let mut cursor = preceding.checked_sub(1);
    let mut stack: Vec<HeadingLevel> = Vec::new();
    while let Some(index) = cursor {
        #[cfg(test)]
        HEADING_ENTRIES_VISITED.set(HEADING_ENTRIES_VISITED.get() + 1);
        let (offset, level, ref text) = entries[index];
        // A page that starts inside a heading line, as when the page was located by the heading's
        // text behind its `# ` marker, holds that heading (#4359). ~keep
        if page_start.is_some_and(|page_start| offset < page_start && heading_map.ends[index] <= page_start) {
            break;
        }
        stack.push(HeadingLevel {
            level,
            text: text.clone(),
        });
        cursor = heading_map.parents[index];
    }
    stack.reverse();

    if stack.is_empty() {
        None
    } else {
        Some(HeadingContext { headings: stack })
    }
}

fn heading_level_to_u8(level: pulldown_cmark::HeadingLevel) -> u8 {
    match level {
        pulldown_cmark::HeadingLevel::H1 => 1,
        pulldown_cmark::HeadingLevel::H2 => 2,
        pulldown_cmark::HeadingLevel::H3 => 3,
        pulldown_cmark::HeadingLevel::H4 => 4,
        pulldown_cmark::HeadingLevel::H5 => 5,
        pulldown_cmark::HeadingLevel::H6 => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(byte_start: usize, map: &HeadingMap, pages: Option<&[PageBoundary]>) -> Option<HeadingContext> {
        let index = pages.map(|p| PageIndex::new(p).unwrap());
        resolve_heading_context(byte_start, map, index.as_ref())
    }

    #[test]
    fn a_recorded_heading_drops_the_note_markers_of_the_rendering() {
        let text = "Stock [^a][^1][^2]";
        let map = build_span_heading_map(text, std::iter::once((0, text.len(), 1)));

        let context = resolve(0, &map, None).expect("heading context");

        assert_eq!(context.headings[0].text, "Stock [^a]");
    }

    /// The pre-index lookup: linear scans over every boundary.
    fn page_start_for_offset(byte_start: usize, page_boundaries: &[PageBoundary]) -> Option<usize> {
        page_boundaries
            .iter()
            .find(|b| byte_start >= b.byte_start && byte_start < b.byte_end)
            .or_else(|| page_boundaries.iter().rev().find(|b| b.byte_start <= byte_start))
            .map(|b| b.byte_start)
    }

    /// A page located by its plain text starts behind the `# ` of the rendered heading (#4359).
    #[test]
    fn should_keep_a_heading_whose_line_holds_the_page_start() {
        let md = "# Alpha\n\nx\n\n## Beta\n\n### Gamma\n\ny";
        let body = md.len() - 1;
        let path = |map: &HeadingMap, page_start: usize| -> Vec<String> {
            let pages = [PageBoundary {
                byte_start: page_start,
                byte_end: md.len(),
                page_number: 1,
            }];
            let context = resolve(body, map, Some(&pages)).expect("heading context");
            context.headings.into_iter().map(|h| h.text).collect()
        };

        let map = build_heading_map(md);
        assert_eq!(path(&map, 2), ["Alpha", "Beta", "Gamma"]);
        // A page starting behind the marker of `## Beta` leaves `# Alpha` on the previous page.
        let beta = md.find("Beta").expect("heading");
        assert_eq!(path(&map, beta), ["Beta", "Gamma"]);
        // A page starting where the heading line ends leaves `# Alpha` on the previous page.
        assert_eq!(path(&map, map.ends[0]), ["Beta", "Gamma"]);
        // A chunk that starts at `## Beta` with the page starting behind its marker opens that page.
        let beta_line = md.find("## Beta").expect("heading");
        let two_pages = [
            PageBoundary {
                byte_start: 0,
                byte_end: beta_line - 2,
                page_number: 1,
            },
            PageBoundary {
                byte_start: beta_line + 3,
                byte_end: md.len(),
                page_number: 2,
            },
        ];
        let opening = resolve(beta_line, &build_heading_map(md), Some(&two_pages)).expect("heading context");
        let opening: Vec<String> = opening.headings.into_iter().map(|h| h.text).collect();
        assert_eq!(opening, ["Beta"]);
        // Offsets of another rendering only say where a heading starts.
        assert_eq!(path(&build_foreign_heading_map(md), 2), ["Beta", "Gamma"]);
    }

    /// A page that starts exactly at the end of a heading line did not start inside that
    /// line, so a chunk starting inside it still sees the heading (#4359).
    #[test]
    fn should_keep_a_heading_when_the_next_page_starts_at_its_line_end() {
        let md = "# Alpha\n\nbody";
        let map = build_heading_map(md);
        let line_end = map.ends[0];
        let inside = md.find("Alpha").expect("heading text");
        let pages = [
            PageBoundary {
                byte_start: 0,
                byte_end: line_end,
                page_number: 1,
            },
            PageBoundary {
                byte_start: line_end,
                byte_end: md.len(),
                page_number: 2,
            },
        ];

        let context = resolve(inside, &map, Some(&pages)).expect("heading context");
        let path: Vec<String> = context.headings.into_iter().map(|h| h.text).collect();
        assert_eq!(path, ["Alpha"]);
    }

    /// With a heading source apart from the chunked text, its heading offsets and ends belong to
    /// another rendering, so a heading from a previous page stays out of a later page (#1289)
    /// even when its end in that rendering lies past the page start.
    #[test]
    fn should_scope_a_separate_heading_source_by_where_its_headings_start() {
        use crate::chunking::{HeadingScope, chunk_text_with_heading_source};
        use crate::core::config::processing::{ChunkerType, ChunkingConfig};

        let text = "Intro paragraph one.\n\nSecond page body text.";
        let page_start = text.find("Second").expect("second paragraph");
        let pages = [
            PageBoundary {
                byte_start: 0,
                byte_end: page_start,
                page_number: 1,
            },
            PageBoundary {
                byte_start: page_start,
                byte_end: text.len(),
                page_number: 2,
            },
        ];
        let source = "# A heading line that runs on far beyond the end of the first page\n\nBody.";
        let config = ChunkingConfig {
            max_size: 25,
            overlap: 0,
            chunker_type: ChunkerType::Markdown,
            ..Default::default()
        };

        let result = chunk_text_with_heading_source(
            crate::plugins::set::default_plugin_set(),
            text,
            &config,
            Some(&pages),
            Some(source),
            Some(&[
                PageBoundary {
                    byte_start: 0,
                    byte_end: source.len(),
                    page_number: 1,
                },
                PageBoundary {
                    byte_start: source.len(),
                    byte_end: source.len(),
                    page_number: 2,
                },
            ]),
            HeadingScope::Page,
            &|| false,
            &crate::chunking::vectors::EmbeddingMemo::default(),
        )
        .expect("chunking");

        let on_page_two = result
            .chunks
            .iter()
            .find(|chunk| chunk.metadata.byte_start >= page_start)
            .expect("a chunk on page 2");
        assert!(on_page_two.metadata.heading_context.is_none(), "{on_page_two:#?}");
    }

    #[cfg(feature = "office")]
    const PLAIN: &str = "Intro\n\nAlpha heading\n\nbody alpha text here\n\nBeta heading\n\nbody beta text";
    #[cfg(feature = "office")]
    // Longer than PLAIN by its heading markers and bold spans, so a plain offset reaches a heading
    // of this text only well before it.
    const MARKDOWN: &str =
        "# Intro\n\n## Alpha heading\n\n**body** **alpha** **text** **here**\n\n## Beta heading\n\nbody beta text";

    fn pages_at(starts: &[usize], len: usize) -> Vec<PageBoundary> {
        starts
            .iter()
            .enumerate()
            .map(|(i, &byte_start)| PageBoundary {
                byte_start,
                byte_end: starts.get(i + 1).copied().unwrap_or(len),
                page_number: i as u32 + 1,
            })
            .collect()
    }

    #[cfg(feature = "office")]
    fn heading_paths(
        plain_pages: Option<&[PageBoundary]>,
        markdown_pages: Option<&[PageBoundary]>,
        scope: crate::chunking::HeadingScope,
    ) -> Vec<(String, Vec<String>)> {
        use crate::chunking::chunk_text_with_heading_source;
        use crate::core::config::processing::{ChunkerType, ChunkingConfig};

        let config = ChunkingConfig {
            max_size: 30,
            overlap: 0,
            chunker_type: ChunkerType::Markdown,
            ..Default::default()
        };
        let result = chunk_text_with_heading_source(
            crate::plugins::set::default_plugin_set(),
            PLAIN,
            &config,
            plain_pages,
            Some(MARKDOWN),
            markdown_pages,
            scope,
            &|| false,
            &crate::chunking::vectors::EmbeddingMemo::default(),
        )
        .expect("chunking");
        result
            .chunks
            .into_iter()
            .map(|chunk| {
                let path = chunk
                    .metadata
                    .heading_context
                    .map(|c| c.headings.into_iter().map(|h| h.text).collect())
                    .unwrap_or_default();
                (chunk.content, path)
            })
            .collect()
    }

    #[cfg(feature = "office")]
    fn path_of<'a>(paths: &'a [(String, Vec<String>)], needle: &str) -> &'a [String] {
        &paths
            .iter()
            .find(|(content, _)| content.contains(needle))
            .unwrap_or_else(|| panic!("no chunk holds {needle:?}: {paths:#?}"))
            .1
    }

    /// A chunk starting in a new section resolves that section's headings, not the previous
    /// section's, although the rendering's heading offsets run ahead of the plain offsets (#4452).
    #[cfg(feature = "office")]
    #[test]
    fn should_resolve_the_section_a_plain_chunk_starts_in() {
        let paths = heading_paths(None, None, crate::chunking::HeadingScope::Document);
        assert_eq!(path_of(&paths, "body alpha"), ["Intro", "Alpha heading"], "{paths:#?}");
        assert_eq!(path_of(&paths, "body beta"), ["Intro", "Beta heading"], "{paths:#?}");
    }

    #[cfg(feature = "office")]
    #[test]
    fn should_map_a_plain_chunk_through_the_page_it_starts_on() {
        let plain_beta = PLAIN.find("Beta heading").expect("heading");
        let markdown_beta = MARKDOWN.find("## Beta heading").expect("heading");
        let plain_pages = pages_at(&[0, plain_beta], PLAIN.len());
        let markdown_pages = pages_at(&[0, markdown_beta], MARKDOWN.len());
        for scope in [
            crate::chunking::HeadingScope::Document,
            crate::chunking::HeadingScope::Page,
        ] {
            let paths = heading_paths(Some(&plain_pages), Some(&markdown_pages), scope);
            assert_eq!(
                path_of(&paths, "body beta").last().map(String::as_str),
                Some("Beta heading")
            );
        }
    }

    /// With page scope, the previous page's headings stay on that page: a page opening with body
    /// text under a heading of the page before has none; with document scope it keeps them.
    #[cfg(feature = "office")]
    #[test]
    fn should_not_carry_a_previous_page_heading_into_a_page_scoped_plain_chunk() {
        let plain_pages = pages_at(&[0, PLAIN.find("body alpha").expect("body")], PLAIN.len());
        let markdown_pages = pages_at(&[0, MARKDOWN.find("**body** **alpha**").expect("body")], MARKDOWN.len());
        let paths = heading_paths(
            Some(&plain_pages),
            Some(&markdown_pages),
            crate::chunking::HeadingScope::Page,
        );
        assert!(path_of(&paths, "body alpha").is_empty(), "{paths:#?}");
        let paths = heading_paths(
            Some(&plain_pages),
            Some(&markdown_pages),
            crate::chunking::HeadingScope::Document,
        );
        assert_eq!(path_of(&paths, "body alpha"), ["Intro", "Alpha heading"], "{paths:#?}");
    }

    /// A heading source cut into other pages than the chunked text cannot be mapped, so its
    /// headings are resolved at the chunks' plain offsets instead of being dropped.
    #[cfg(feature = "office")]
    #[test]
    fn should_not_guess_when_the_page_counts_of_the_two_renderings_differ() {
        let plain_pages = pages_at(&[0, PLAIN.find("Beta heading").expect("heading")], PLAIN.len());
        let markdown_pages = pages_at(&[0], MARKDOWN.len());
        for markdown in [Some(markdown_pages.as_slice()), None] {
            let paths = heading_paths(Some(&plain_pages), markdown, crate::chunking::HeadingScope::Document);
            assert!(paths.iter().any(|(_, path)| !path.is_empty()), "{paths:#?}");
        }
        assert!(HeadingAlignment::new(PLAIN.len(), None, MARKDOWN, Some(&markdown_pages)).is_none());
    }

    #[test]
    fn should_not_move_the_cursor_on_a_short_repeated_first_line() {
        let markdown = format!(
            "{}\n1.\n1.\n{}\nsome longer distinctive line\n",
            "a".repeat(40),
            "b".repeat(40)
        );
        let mut alignment = HeadingAlignment::new(markdown.len(), None, &markdown, None).expect("no pages");
        let estimate = 10;
        assert_eq!(alignment.markdown_offset(estimate, "1."), estimate);
        assert_eq!(alignment.cursor, 0);
        let want = markdown.find("some longer distinctive line").expect("line");
        assert_eq!(alignment.markdown_offset(want, "some longer distinctive line"), want);
    }

    #[test]
    fn should_map_a_repeated_first_line_to_successive_occurrences() {
        let markdown = "# Same heading line\n\none\n\n# Same heading line\n\ntwo\n\n# Same heading line\n\nthree\n";
        let plain = markdown.replace("# ", "");
        let mut alignment = HeadingAlignment::new(plain.len(), None, markdown, None).expect("no pages");
        let wanted: Vec<usize> = markdown.match_indices("Same heading line").map(|(at, _)| at).collect();
        let mapped: Vec<usize> = plain
            .match_indices("Same heading line")
            .map(|(at, _)| alignment.markdown_offset(at, "Same heading line\n\nbody"))
            .collect();
        assert_eq!(mapped, wanted);
    }

    /// A chunk opening at a heading resolves that heading even when its line appears earlier in
    /// the document, as when the heading repeats the opening paragraph or follows an image alt
    /// (#4684).
    #[test]
    fn should_anchor_a_repeated_heading_line_to_its_own_occurrence() {
        let heading = "Applied Logistic Regression Second Edition Book And Solutions Manual Set";
        let markdown = format!("Download Ebook {heading}\n\n# {heading}\n\nbody");
        let plain = format!("Download Ebook {heading}\n\n{heading}\n\nbody");
        let mut alignment = HeadingAlignment::new(plain.len(), None, &markdown, None).expect("no pages");
        let plain_start = plain.find(&format!("\n\n{heading}\n\n")).expect("heading") + 2;
        let mapped = alignment.markdown_offset(plain_start, heading);
        let markdown_start = markdown.find(&format!("# {heading}")).expect("heading");
        assert_eq!(mapped, markdown_start + 2);
        let context = resolve_heading_context(mapped, &build_heading_map(&markdown), None).expect("heading context");
        let path: Vec<String> = context.headings.into_iter().map(|h| h.text).collect();
        assert_eq!(path, [heading]);
    }

    /// A page located by its heading's text starts behind the `## ` marker, so the heading's own
    /// line must still belong to that page (#4452).
    #[test]
    fn should_keep_the_heading_of_a_page_located_behind_its_marker() {
        use crate::chunking::{HeadingScope, chunk_text_with_heading_source};
        use crate::core::config::processing::{ChunkerType, ChunkingConfig};

        let plain = "  Title Slide\nWith a subtitle\n\n  Things to think about\nHow much is enough?\n";
        let markdown = "## Title Slide\n\nWith a subtitle\n\n## Things to think about\n\nHow much is enough?\n";
        let at = |text: &str, needle: &str| text.find(needle).expect("needle");
        let plain_pages = pages_at(&[at(plain, "Title"), at(plain, "Things")], plain.len());
        let markdown_pages = pages_at(&[at(markdown, "Title"), at(markdown, "Things")], markdown.len());
        let config = ChunkingConfig {
            max_size: 400,
            overlap: 0,
            chunker_type: ChunkerType::Markdown,
            ..Default::default()
        };
        let result = chunk_text_with_heading_source(
            crate::plugins::set::default_plugin_set(),
            plain,
            &config,
            Some(&plain_pages),
            Some(markdown),
            Some(&markdown_pages),
            HeadingScope::Page,
            &|| false,
            &crate::chunking::vectors::EmbeddingMemo::default(),
        )
        .expect("chunking");
        let first = result.chunks.first().expect("a chunk");
        let path: Vec<String> = first
            .metadata
            .heading_context
            .as_ref()
            .map(|c| c.headings.iter().map(|h| h.text.clone()).collect())
            .unwrap_or_default();
        assert_eq!(path, ["Title Slide"], "{:?}", first.content);
    }

    #[test]
    fn should_clamp_a_mapped_offset_to_its_markdown_page() {
        let plain_pages = pages_at(&[0, 10], 20);
        let markdown_pages = pages_at(&[0, 12], 14);
        let markdown = "x".repeat(14);
        let mut alignment =
            HeadingAlignment::new(20, Some(&plain_pages), &markdown, Some(&markdown_pages)).expect("same pages");
        assert_eq!(alignment.markdown_offset(15, "no such text"), 14);
        assert_eq!(alignment.markdown_offset(3, "no such text"), 3);
    }

    #[test]
    fn test_build_heading_map_basic() {
        let md = "# Title\n\nSome text.\n\n## Section 1\n\nContent.\n\n## Section 2\n\nMore content.";
        let map = build_heading_map(md);
        assert_eq!(map.entries.len(), 3);
        assert_eq!(map.entries[0], (0, 1, "Title".to_string()));
        assert_eq!(map.entries[1].1, 2);
        assert_eq!(map.entries[1].2, "Section 1");
        assert_eq!(map.entries[2].1, 2);
        assert_eq!(map.entries[2].2, "Section 2");
    }

    #[test]
    fn test_build_heading_map_nested() {
        let md = "# H1\n\n## H2\n\n### H3\n\nText.";
        let map = build_heading_map(md);
        assert_eq!(map.entries.len(), 3);
        assert_eq!(map.entries[0].1, 1);
        assert_eq!(map.entries[1].1, 2);
        assert_eq!(map.entries[2].1, 3);
    }

    #[test]
    fn test_build_heading_map_no_headings() {
        let md = "Just plain text without any headings.";
        let map = build_heading_map(md);
        assert!(map.is_empty());
    }

    #[test]
    fn test_build_heading_map_with_code_in_heading() {
        let md = "# Title with `code`\n\nText.";
        let map = build_heading_map(md);
        assert_eq!(map.entries.len(), 1);
        assert_eq!(map.entries[0].2, "Title with code");
    }

    #[test]
    fn test_resolve_heading_context_under_h2() {
        let map = HeadingMap::new(vec![
            (0, 1, "Title".to_string()),
            (10, 2, "Section A".to_string()),
            (30, 2, "Section B".to_string()),
        ]);
        let ctx = resolve(15, &map, None).unwrap();
        assert_eq!(ctx.headings.len(), 2);
        assert_eq!(ctx.headings[0].level, 1);
        assert_eq!(ctx.headings[0].text, "Title");
        assert_eq!(ctx.headings[1].level, 2);
        assert_eq!(ctx.headings[1].text, "Section A");
    }

    #[test]
    fn test_resolve_heading_context_root() {
        let map = HeadingMap::new(vec![(10, 1, "Title".to_string())]);
        let ctx = resolve(0, &map, None);
        assert!(ctx.is_none());
    }

    #[test]
    fn test_resolve_heading_context_superseded() {
        let map = HeadingMap::new(vec![
            (0, 1, "Title".to_string()),
            (10, 2, "Section A".to_string()),
            (20, 3, "Subsection".to_string()),
            (30, 2, "Section B".to_string()),
        ]);
        let ctx = resolve(35, &map, None).unwrap();
        assert_eq!(ctx.headings.len(), 2);
        assert_eq!(ctx.headings[1].text, "Section B");
    }

    #[test]
    fn test_resolve_heading_context_deep_nesting() {
        let map = HeadingMap::new(vec![
            (0, 1, "H1".to_string()),
            (5, 2, "H2".to_string()),
            (10, 3, "H3".to_string()),
            (15, 4, "H4".to_string()),
        ]);
        let ctx = resolve(20, &map, None).unwrap();
        assert_eq!(ctx.headings.len(), 4);
        assert_eq!(ctx.headings[3].level, 4);
    }

    /// Regression test for #1289: a heading declared on an earlier page must not
    /// leak into a later page's chunk when that later page carries no heading of
    /// its own — the classic symptom for concatenated documents (e.g. doc 1's
    /// title showing up on doc 2's / doc 3's un-headed pages).
    #[test]
    fn test_resolve_heading_context_resets_at_page_boundary_without_new_heading() {
        let map = HeadingMap::new(vec![(0, 1, "Doc 1 Title".to_string())]);
        let page_boundaries = [
            PageBoundary {
                page_number: 1,
                byte_start: 0,
                byte_end: 20,
            },
            PageBoundary {
                page_number: 2,
                byte_start: 20,
                byte_end: 40,
            },
            PageBoundary {
                page_number: 3,
                byte_start: 40,
                byte_end: 60,
            },
        ];

        let page_1_ctx = resolve(5, &map, Some(&page_boundaries));
        assert_eq!(
            page_1_ctx.unwrap().headings[0].text,
            "Doc 1 Title",
            "the chunk on the page the heading was declared on must still see it"
        );

        let page_2_ctx = resolve(25, &map, Some(&page_boundaries));
        assert!(
            page_2_ctx.is_none(),
            "page 2 has no heading of its own and must NOT inherit doc 1's title, got: {:?}",
            page_2_ctx
        );

        let page_3_ctx = resolve(45, &map, Some(&page_boundaries));
        assert!(
            page_3_ctx.is_none(),
            "page 3 has no heading of its own and must NOT inherit doc 1's title, got: {:?}",
            page_3_ctx
        );
    }

    /// A heading declared on the same page as the chunk (even mid-page, after
    /// other content) must still build the normal nested hierarchy.
    #[test]
    fn test_resolve_heading_context_same_page_hierarchy_still_builds() {
        let map = HeadingMap::new(vec![(20, 1, "Section".to_string()), (25, 2, "Subsection".to_string())]);
        let page_boundaries = [PageBoundary {
            page_number: 2,
            byte_start: 20,
            byte_end: 40,
        }];

        let ctx = resolve(30, &map, Some(&page_boundaries)).unwrap();
        assert_eq!(ctx.headings.len(), 2);
        assert_eq!(ctx.headings[0].text, "Section");
        assert_eq!(ctx.headings[1].text, "Subsection");
    }

    /// Without page boundary information, behavior is unchanged from pre-#1289:
    /// headings apply for the rest of the text regardless of any (absent) page
    /// structure.
    #[test]
    fn test_resolve_heading_context_no_page_boundaries_is_unrestricted() {
        let map = HeadingMap::new(vec![(0, 1, "Title".to_string())]);
        let ctx = resolve(1000, &map, None);
        assert_eq!(ctx.unwrap().headings[0].text, "Title");
    }

    /// The pre-index algorithm: replay every earlier heading through a stack.
    fn resolve_by_replay(
        byte_start: usize,
        map: &HeadingMap,
        page_boundaries: Option<&[PageBoundary]>,
    ) -> Option<HeadingContext> {
        let page_start = page_boundaries.and_then(|boundaries| {
            let line_end = map
                .entries
                .iter()
                .zip(&map.ends)
                .rev()
                .find(|((offset, _, _), _)| *offset <= byte_start)
                .map(|(_, &end)| end)
                .filter(|&end| byte_start < end);
            line_end
                .and_then(|end| {
                    boundaries
                        .iter()
                        .map(|b| b.byte_start)
                        .find(|&start| start > byte_start && start < end)
                })
                .or_else(|| page_start_for_offset(byte_start, boundaries))
        });
        let mut stack: Vec<HeadingLevel> = Vec::new();
        for (&(offset, level, ref text), &end) in map.entries.iter().zip(&map.ends) {
            if offset > byte_start {
                break;
            }
            if page_start.is_some_and(|page_start| offset < page_start && end <= page_start) {
                continue;
            }
            while stack.last().is_some_and(|h| h.level >= level) {
                stack.pop();
            }
            stack.push(HeadingLevel {
                level,
                text: text.clone(),
            });
        }
        (!stack.is_empty()).then_some(HeadingContext { headings: stack })
    }

    fn heading_dense_markdown(sections: usize) -> String {
        let mut md = String::new();
        for i in 0..sections {
            // Pseudo-random level walk exercises pops, equal levels, and level skips.
            let level = 1 + (i * 7 + i / 3) % 6;
            md.push_str(&format!(
                "{} Heading {i}\n\nBody text for section {i}.\n\n",
                "#".repeat(level)
            ));
        }
        md
    }

    #[test]
    fn test_resolve_heading_context_matches_replay_for_every_offset() {
        let md = heading_dense_markdown(300);
        let map = build_heading_map(&md);
        let boundaries: Vec<PageBoundary> = (0..md.len().div_ceil(500))
            .map(|page| PageBoundary {
                page_number: page as u32 + 1,
                byte_start: page * 500,
                byte_end: ((page + 1) * 500).min(md.len()),
            })
            .collect();
        for byte_start in (0..=md.len()).step_by(7) {
            for pages in [None, Some(boundaries.as_slice())] {
                assert_eq!(
                    format!("{:?}", resolve(byte_start, &map, pages)),
                    format!("{:?}", resolve_by_replay(byte_start, &map, pages)),
                    "mismatch at byte {byte_start}, paged={}",
                    pages.is_some()
                );
            }
        }
    }

    #[test]
    fn test_resolve_heading_context_same_level_headings_resolve_one_deep() {
        let map = HeadingMap::new((0..1000).map(|i| (i * 10, 2, format!("H{i}"))).collect());
        let ctx = resolve(9_995, &map, None).unwrap();
        assert_eq!(ctx.headings.len(), 1);
        assert_eq!(ctx.headings[0].text, "H999");
    }

    /// Replaying every earlier heading per chunk was quadratic: N same-level headings resolved
    /// at N offsets is ~N²/2 replay steps. Following parent links visits only the open stack,
    /// one heading here, so the visits equal the resolutions.
    #[test]
    fn test_resolve_heading_context_scales_linearly_in_heading_count() {
        const HEADINGS: usize = 5_000;
        let map = HeadingMap::new((0..HEADINGS).map(|i| (i * 10, 2, format!("H{i}"))).collect());
        HEADING_ENTRIES_VISITED.set(0);
        for i in 0..HEADINGS {
            let ctx = resolve(i * 10 + 5, &map, None).unwrap();
            assert_eq!(ctx.headings.len(), 1);
        }
        assert_eq!(
            HEADING_ENTRIES_VISITED.get(),
            HEADINGS,
            "resolving {HEADINGS} offsets visited more headings than their open stacks"
        );
    }

    /// End to end: every chunk's heading context from `chunk_text` equals the replay result.
    #[test]
    fn test_chunk_text_heading_context_matches_replay_on_heading_dense_markdown() {
        use crate::chunking::core::chunk_text;
        use crate::core::config::processing::{ChunkerType, ChunkingConfig};

        let md = heading_dense_markdown(400);
        let config = ChunkingConfig {
            max_size: 300,
            overlap: 50,
            chunker_type: ChunkerType::Markdown,
            ..Default::default()
        };
        let map = build_heading_map(&md);
        let result = chunk_text(&md, &config, None).unwrap();
        assert!(result.chunks.len() > 50);
        for chunk in &result.chunks {
            assert_eq!(
                format!("{:?}", chunk.metadata.heading_context),
                format!("{:?}", resolve_by_replay(chunk.metadata.byte_start, &map, None)),
                "chunk at byte {}",
                chunk.metadata.byte_start
            );
        }
    }
}
