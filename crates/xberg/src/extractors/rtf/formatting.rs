//! Text formatting utilities for RTF content.

/// Normalize whitespace in a string, also producing a byte-offset mapping from
/// input positions to output positions. The mapping is a sorted list of
/// `(old_offset, new_offset)` pairs that covers every byte boundary in the
/// input. Callers can use [`map_offset`] to translate an arbitrary input byte
/// offset to the corresponding output byte offset.
struct LineInfo<'a> {
    trimmed: &'a str,
    /// Byte offset of `trimmed` within the original string `s`.
    start_in_s: usize,
}

/// Split `s` into non-blank lines (with internal blank runs collapsed to a single blank
/// line) and trim leading/trailing blank lines.
fn collect_kept_lines(s: &str) -> Vec<LineInfo<'_>> {
    let mut kept_lines: Vec<LineInfo> = Vec::new();
    let mut last_blank = false;
    let mut line_start = 0usize;
    for line in s.split('\n') {
        let trimmed = line.trim();
        let trim_offset = line_start + (line.len() - line.trim_start().len());
        if trimmed.is_empty() {
            if !last_blank && !kept_lines.is_empty() {
                kept_lines.push(LineInfo {
                    trimmed: "",
                    start_in_s: line_start,
                });
                last_blank = true;
            }
        } else {
            last_blank = false;
            kept_lines.push(LineInfo {
                trimmed,
                start_in_s: trim_offset,
            });
        }
        line_start += line.len() + 1;
    }
    while kept_lines.last().is_some_and(|l| l.trimmed.is_empty()) {
        kept_lines.pop();
    }
    kept_lines
}

/// Join the kept lines with `\n`.
fn join_kept_lines(s: &str, kept_lines: &[LineInfo<'_>]) -> String {
    let mut joined = String::with_capacity(s.len());
    for (li, line_info) in kept_lines.iter().enumerate() {
        if li > 0 {
            joined.push('\n');
        }
        joined.push_str(line_info.trimmed);
    }
    joined
}

/// Yield the dense `(offset in s, offset in the joined text)` pair at every kept character
/// boundary and at the end of `s`, without materialising them.
fn kept_offsets<'a>(s_len: usize, kept_lines: &'a [LineInfo<'a>]) -> impl Iterator<Item = (usize, usize)> + 'a {
    let mut joined_end = 0usize;
    let lines = kept_lines.iter().enumerate().map(move |(index, line_info)| {
        let new_start = if index > 0 { joined_end + 1 } else { 0 };
        joined_end = new_start + line_info.trimmed.len();
        (new_start, line_info)
    });
    let total = kept_lines.iter().map(|line| line.trimmed.len()).sum::<usize>() + kept_lines.len().saturating_sub(1);
    lines
        .flat_map(|(new_start, line_info)| {
            line_info
                .trimmed
                .chars()
                .scan((line_info.start_in_s, new_start), |(old, new), ch| {
                    let pair = (*old, *new);
                    *old += ch.len_utf8();
                    *new += ch.len_utf8();
                    Some(pair)
                })
        })
        .chain(std::iter::once((s_len, total)))
}

/// Append `(old, new)` unless it continues the previous entry's shift, so a run of unchanged
/// text costs one entry. [`apply_mapping`] interpolates between entries, which makes the
/// omitted ones redundant.
fn push_entry(mapping: &mut Vec<(usize, usize)>, old: usize, new: usize) {
    if let Some(&(last_old, last_new)) = mapping.last()
        && old.wrapping_sub(new) == last_old.wrapping_sub(last_new)
    {
        return;
    }
    mapping.push((old, new));
}

/// Collapse consecutive spaces/tabs into a single space, producing an offset mapping.
fn collapse_inline_whitespace(joined: &str) -> (String, Vec<(usize, usize)>) {
    let mut result = String::with_capacity(joined.len());
    let mut mapping2: Vec<(usize, usize)> = Vec::new();
    let mut last_was_space = false;
    let mut joined_byte = 0usize;
    let mut result_byte = 0usize;
    for ch in joined.chars() {
        if ch == '\n' {
            push_entry(&mut mapping2, joined_byte, result_byte);
            result.push('\n');
            joined_byte += 1;
            result_byte += 1;
            last_was_space = false;
        } else if ch == ' ' || ch == '\t' {
            if !last_was_space {
                push_entry(&mut mapping2, joined_byte, result_byte);
                result.push(' ');
                result_byte += 1;
                last_was_space = true;
            }
            joined_byte += ch.len_utf8();
        } else {
            push_entry(&mut mapping2, joined_byte, result_byte);
            result.push(ch);
            joined_byte += ch.len_utf8();
            result_byte += ch.len_utf8();
            last_was_space = false;
        }
    }
    push_entry(&mut mapping2, joined_byte, result_byte);
    (result, mapping2)
}

/// Drop a single space immediately before punctuation (or after `|`), producing an offset
/// mapping from `trimmed`.
fn strip_space_before_punctuation(trimmed: &str) -> (String, Vec<(usize, usize)>) {
    let mut cleaned = String::with_capacity(trimmed.len());
    let mut mapping3: Vec<(usize, usize)> = Vec::new();
    let mut trimmed_byte = 0usize;
    let mut cleaned_byte = 0usize;
    let mut previous: Option<char> = None;
    let mut chars = trimmed.chars().peekable();
    while let Some(ch) = chars.next() {
        let skip = ch == ' '
            && ((chars
                .peek()
                .is_some_and(|next| matches!(next, '.' | ',' | ';' | ':' | '!' | '?' | '|'))
                && previous != Some(' '))
                || previous == Some('|'));
        previous = Some(ch);
        trimmed_byte += ch.len_utf8();
        if skip {
            continue;
        }
        push_entry(&mut mapping3, trimmed_byte - ch.len_utf8(), cleaned_byte);
        cleaned.push(ch);
        cleaned_byte += ch.len_utf8();
    }
    push_entry(&mut mapping3, trimmed_byte, cleaned_byte);
    (cleaned, mapping3)
}

/// Compose the three stage mappings into a single `s`-to-`cleaned` offset mapping, keeping only
/// the entries where the shift changes. `offsets` is the dense first-stage mapping, consumed
/// lazily so it is never held in memory.
fn compose_final_mapping(
    offsets: impl Iterator<Item = (usize, usize)>,
    mapping2: &[(usize, usize)],
    mapping3: &[(usize, usize)],
    trim_start: usize,
) -> Vec<(usize, usize)> {
    let mut mapping: Vec<(usize, usize)> = Vec::new();
    for (s_off, joined_off) in offsets {
        let result_off = apply_mapping(mapping2, joined_off);
        let cleaned_off = match result_off.checked_sub(trim_start) {
            Some(trimmed_off) => apply_mapping(mapping3, trimmed_off),
            None => 0,
        };
        push_entry(&mut mapping, s_off, cleaned_off);
    }
    mapping.shrink_to_fit();
    mapping
}

pub(crate) fn normalize_whitespace_with_mapping(s: &str) -> (String, Vec<(usize, usize)>) {
    let kept_lines = collect_kept_lines(s);
    let joined = join_kept_lines(s, &kept_lines);
    let (result, mapping2) = collapse_inline_whitespace(&joined);
    drop(joined);

    let trimmed_result = result.trim();
    let trim_start = result.len() - result.trim_start().len();

    let (cleaned, mapping3) = strip_space_before_punctuation(trimmed_result);

    let final_mapping = compose_final_mapping(kept_offsets(s.len(), &kept_lines), &mapping2, &mapping3, trim_start);

    (cleaned, final_mapping)
}

/// Look up a byte offset in a sorted mapping using binary search and interpolation.
fn apply_mapping(mapping: &[(usize, usize)], offset: usize) -> usize {
    if mapping.is_empty() {
        return offset;
    }
    match mapping.binary_search_by_key(&offset, |&(old, _)| old) {
        Ok(i) => mapping[i].1,
        Err(0) => mapping[0].1,
        Err(i) if i >= mapping.len() => {
            let (last_old, last_new) = mapping[mapping.len() - 1];
            if offset >= last_old {
                last_new + (offset - last_old)
            } else {
                last_new
            }
        }
        Err(i) => {
            let (old_lo, new_lo) = mapping[i - 1];
            let delta = offset - old_lo;
            new_lo + delta
        }
    }
}

/// Map a byte offset from the pre-normalized string to the post-normalized string.
pub(crate) fn map_offset(mapping: &[(usize, usize)], offset: usize) -> usize {
    apply_mapping(mapping, offset)
}

/// Normalize whitespace in a string.
///
/// - Collapses multiple consecutive spaces/tabs into a single space
/// - Preserves single newlines (paragraph breaks from \par)
/// - Collapses multiple consecutive newlines into a double newline
/// - Trims leading/trailing whitespace from each line
/// - Trims leading/trailing blank lines
#[cfg_attr(alef, alef(skip))]
pub fn normalize_whitespace(s: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    let mut last_blank = false;

    for line in s.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !last_blank && !lines.is_empty() {
                lines.push("");
                last_blank = true;
            }
        } else {
            last_blank = false;
            lines.push(trimmed);
        }
    }

    while lines.last() == Some(&"") {
        lines.pop();
    }

    let joined = lines.join("\n");

    let mut result = String::with_capacity(joined.len());
    let mut last_was_space = false;
    for ch in joined.chars() {
        if ch == '\n' {
            result.push('\n');
            last_was_space = false;
        } else if ch == ' ' || ch == '\t' {
            if !last_was_space {
                result.push(' ');
                last_was_space = true;
            }
        } else {
            result.push(ch);
            last_was_space = false;
        }
    }

    let result = result.trim();
    let mut cleaned = String::with_capacity(result.len());
    let mut previous: Option<char> = None;
    let mut chars = result.chars().peekable();
    while let Some(ch) = chars.next() {
        let skip = ch == ' '
            && ((chars
                .peek()
                .is_some_and(|next| matches!(next, '.' | ',' | ';' | ':' | '!' | '?' | '|'))
                && previous != Some(' '))
                || previous == Some('|'));
        previous = Some(ch);
        if !skip {
            cleaned.push(ch);
        }
    }
    cleaned
}

#[cfg(test)]
#[path = "formatting_tests.rs"]
mod tests;
