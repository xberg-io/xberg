//! Element page spans and page slicing for formatted output rendered once.

use std::collections::BTreeMap;

/// Byte ranges of each page's text in a single formatted rendering. A page can own more
/// than one range when its elements are not adjacent in the rendered document (a footnote
/// definition emitted after the body, for example).
pub(crate) struct PageSegments {
    pub(crate) ranges: BTreeMap<u32, Vec<(usize, usize)>>,
}

impl PageSegments {
    pub(crate) fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// One byte range for each page, in text order, the last one reaching the end of the text.
    /// The note definitions after the body return to earlier pages and stay in the last range.
    /// `None` when the pages are otherwise out of order.
    #[cfg(feature = "chunking")]
    pub(crate) fn page_boundaries(&self, content_len: usize) -> Option<Vec<crate::types::PageBoundary>> {
        let mut runs: Vec<(usize, usize, u32)> = self
            .ranges
            .iter()
            .flat_map(|(&page, ranges)| ranges.iter().map(move |&(start, end)| (start, end, page)))
            .collect();
        runs.sort_unstable();
        let mut boundaries: Vec<crate::types::PageBoundary> = Vec::new();
        let mut in_definitions = false;
        for (byte_start, byte_end, page_number) in runs {
            match boundaries.last_mut() {
                Some(last) if last.page_number == page_number && !in_definitions => last.byte_end = byte_end,
                Some(last) if page_number <= last.page_number => {
                    if !boundaries.iter().any(|boundary| boundary.page_number == page_number) {
                        return None;
                    }
                    in_definitions = true;
                }
                _ if in_definitions => return None,
                _ => boundaries.push(crate::types::PageBoundary {
                    page_number,
                    byte_start,
                    byte_end,
                }),
            }
        }
        boundaries.last_mut()?.byte_end = content_len;
        Some(boundaries)
    }
}

/// The markers that bracket a rendered run inserted into a comrak output.
const MARKER_OPEN: char = '\u{F8E0}';
const MARKER_CLOSE: char = '\u{F8E1}';

pub(crate) fn marker_token(kind: char, id: usize) -> String {
    format!("{MARKER_OPEN}{kind}{id}{MARKER_CLOSE}")
}

/// Whether `text` holds a marker delimiter, which would make a marked rendering ambiguous.
pub(crate) fn holds_marker_delimiters(text: &str) -> bool {
    text.contains([MARKER_OPEN, MARKER_CLOSE])
}

/// Strip the run markers from a marked rendering and record the byte range in the clean
/// text that each marked run occupies. `runs[id]` is the page the run belongs to, or `None`
/// for elements outside any page (their bytes belong to no page).
pub(crate) fn strip_markers(marked: &str, runs: &[Option<u32>]) -> (String, Option<PageSegments>) {
    let mut clean = String::with_capacity(marked.len());
    let mut ranges: BTreeMap<u32, Vec<(usize, usize)>> = BTreeMap::new();
    let mut seen = vec![false; runs.len()];
    let mut segment_start = 0usize;
    let mut valid = true;
    let mut rest = marked;
    while let Some(start) = rest.find(MARKER_OPEN) {
        clean.push_str(&rest[..start]);
        let after = &rest[start + MARKER_OPEN.len_utf8()..];
        let Some(end) = after.find(MARKER_CLOSE) else {
            clean.push(MARKER_OPEN);
            rest = after;
            continue;
        };
        let body = &after[..end];
        let mut chars = body.chars();
        let kind = chars.next();
        let id = chars.as_str().parse::<usize>().ok();
        match id {
            Some(id) if id < runs.len() && !seen[id] => {
                let (suffix, tail) = marker_suffix(kind, &after[end + MARKER_CLOSE.len_utf8()..]);
                clean.push_str(suffix);
                let clean_end = clean.len();
                if clean_end > segment_start {
                    if let Some(page) = runs[id] {
                        ranges.entry(page).or_default().push((segment_start, clean_end));
                    }
                    segment_start = clean_end;
                }
                seen[id] = true;
                rest = tail;
                continue;
            }
            _ => {
                valid = false;
                clean.push(MARKER_OPEN);
                clean.push_str(body);
                clean.push(MARKER_CLOSE);
            }
        }
        rest = &after[end + MARKER_CLOSE.len_utf8()..];
    }
    clean.push_str(rest);
    let segments = (valid && runs.iter().enumerate().all(|(id, _)| seen[id]))
        .then_some(PageSegments { ranges })
        .filter(|segments| !segments.is_empty());
    (clean, segments)
}

/// Text that closes the element whose marker precedes it and belongs to that element's
/// page: a table row's closing pipe and row end, or a code fence's closing line.
fn marker_suffix(kind: Option<char>, rest: &str) -> (&str, &str) {
    match kind {
        Some('T') => {
            let mut end = rest.find('\n').map_or(rest.len(), |i| i + 1);
            let line_end = rest[end..].find('\n').map_or(rest.len(), |i| end + i + 1);
            let next_line = rest[end..line_end].trim();
            if next_line.starts_with('|') && next_line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t')) {
                end = line_end;
            }
            (&rest[..end], &rest[end..])
        }
        // A streamed table's last row: its line end belongs to the row, as a `T` marker's does.
        Some('S') => {
            let end = usize::from(rest.starts_with('\n'));
            (&rest[..end], &rest[end..])
        }
        Some('C') => {
            let mut end = usize::from(rest.starts_with('\n'));
            while rest[end..].starts_with([' ', '\t', '>']) {
                end += 1;
            }
            let fence = rest[end..].bytes().next().filter(|b| matches!(b, b'`' | b'~'));
            if let Some(fence) = fence {
                while rest.as_bytes().get(end) == Some(&fence) {
                    end += 1;
                }
            }
            (&rest[..end], &rest[end..])
        }
        _ => ("", rest),
    }
}

/// Build page ranges from per-element end offsets in a rendered document. Each entry is
/// `(end_offset, page)` in output order; the bytes since the previous element's end belong
/// to this element. Entries with no page still advance the boundary, so their bytes are
/// left out of every page.
pub(crate) fn segments_from_ends(spans: &[(usize, Option<u32>)], body_end: usize) -> Option<PageSegments> {
    let mut previous_end = 0usize;
    let mut ranges: BTreeMap<u32, Vec<(usize, usize)>> = BTreeMap::new();
    for &(end, page) in spans {
        let end = end.min(body_end);
        if end > previous_end {
            if let Some(page) = page {
                ranges.entry(page).or_default().push((previous_end, end));
            }
            previous_end = end;
        }
    }
    (!ranges.is_empty()).then_some(PageSegments { ranges })
}

/// The content of `page` cut from a full rendering, with the leading block separators
/// trimmed and one trailing newline when non-empty. `None` when the page wrote no visible
/// text, so the caller keeps the page's original content as `render_sub_page` does.
pub(crate) fn page_content(content: &str, segments: &PageSegments, page: u32) -> Option<String> {
    let ranges = segments.ranges.get(&page)?;
    let mut text = String::new();
    for &(start, end) in ranges {
        let slice = content.get(start..end)?;
        text.push_str(slice);
    }
    let trimmed = text.trim_start_matches('\n').trim_end();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(trimmed.len() + 1);
    out.push_str(trimmed);
    out.push('\n');
    Some(out)
}

#[cfg(all(test, feature = "chunking"))]
mod tests {
    use super::*;

    fn boundaries(ranges: &[(u32, &[(usize, usize)])]) -> Option<Vec<(u32, usize, usize)>> {
        let segments = PageSegments {
            ranges: ranges.iter().map(|&(page, ranges)| (page, ranges.to_vec())).collect(),
        };
        let boundaries = segments.page_boundaries(100)?;
        Some(
            boundaries
                .iter()
                .map(|b| (b.page_number, b.byte_start, b.byte_end))
                .collect(),
        )
    }

    #[test]
    fn definitions_after_the_body_stay_in_the_last_page() {
        assert_eq!(
            boundaries(&[(1, &[(0, 10), (30, 40)]), (2, &[(10, 30), (40, 50)])]),
            Some(vec![(1, 0, 10), (2, 10, 100)])
        );
    }

    #[test]
    fn adjacent_runs_of_a_page_are_one_range() {
        assert_eq!(
            boundaries(&[(1, &[(0, 10), (10, 20)]), (2, &[(20, 30)])]),
            Some(vec![(1, 0, 20), (2, 20, 100)])
        );
    }

    #[test]
    fn pages_out_of_order_have_no_boundaries() {
        assert_eq!(boundaries(&[(1, &[(10, 20)]), (2, &[(0, 10)])]), None);
        assert_eq!(
            boundaries(&[(1, &[(0, 10), (20, 30)]), (2, &[(10, 20)]), (3, &[(30, 40)])]),
            None
        );
    }
}
