//! String and comment rules that every content stream scanner shares: where a literal string, a dictionary or a hex
//! string ends, even when it never closes, and where a `%` comment ends. Strict audit parsing and the object lexer
//! do not use this module; they refuse an unclosed string, dictionary or hex string.

use super::parser::{fixed_arity, is_operator_start, parse_operator_name, strict_operands};
use crate::lexer::skip_ws;
use crate::object::Object;
use crate::parser::parse_strict_object;

/// How far from its `(` a stop line may lie and still end an unclosed string: the PDF 1.7 limit for a string
/// (Annex C). A stop line farther away leaves the string unclosed. An unclosed dictionary or hex string uses the
/// same distance from its opener, so that one judgement ends all three.
const STRING_RECOVERY_LOOKAHEAD: usize = 32_767;

/// Where the literal string that opens at `data[open]` ends.
///
/// `Closed(end)`: the matching `)`; `end` is the index after it. `Recovered(end)`: the string never closes and
/// ends at `end`, the start of the first later line that holds a complete content operator (see `is_stop_line`);
/// the bytes between the `(` and `end` are dropped. `Unclosed`: no matching `)` and no such line within
/// `STRING_RECOVERY_LOOKAHEAD` bytes of the `(`; callers keep their old handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StringEnd {
    Closed(usize),
    Recovered(usize),
    Unclosed,
}

/// Find where the literal string that opens at `data[open]` (a `(`) ends.
///
/// A string that closes is never cut, however long it is and whatever its lines look like: the scan always
/// runs to the matching `)` first, and the stop line only counts when the data ends with the string open.
pub(super) fn literal_string_end(data: &[u8], open: usize) -> StringEnd {
    closing_paren_end(data, open).map_or_else(|| recovery_end(data, open), StringEnd::Closed)
}

/// The ends of the literal strings, dictionaries and hex strings of one stream, for a scanner that asks about each
/// one it meets.
///
/// Only a scan to the end of the data tells an unclosed string from one that closes. A scanner that resumes
/// after a recovered string meets the next `(` before that end, so a new scan for each string costs the square
/// of the stream length. The first unclosed string records which later `(` never close either; a later
/// question about one of them scans only the recovery lookahead. A dictionary and a hex string keep the same
/// kind of record: the `<<` that never close, and the point after which no `>` is left.
pub(super) struct StringEnds<'a> {
    data: &'a [u8],
    unclosed: Option<UnclosedParens>,
    unclosed_dicts: Option<UnclosedDicts>,
    no_gt_from: Option<usize>,
}

impl<'a> StringEnds<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            unclosed: None,
            unclosed_dicts: None,
            no_gt_from: None,
        }
    }

    /// Where the dictionary that opens with `<<` at `data[open]` ends.
    ///
    /// `Closed(end)`: the matching `>>`, however far it lies; a `>>` or `<<` inside a closed string, a hex string
    /// or a `%` comment counts for nothing. `Recovered(end)`: the dictionary never closes and ends at the start of
    /// the first later stop line that lies wholly within `STRING_RECOVERY_LOOKAHEAD` bytes of the `<<` (the bytes
    /// between are dropped). A string in the dictionary that never closes ends it at the stop line of that
    /// string, as [`literal_string_end`] finds it, whatever lines come before the string. `Unclosed`: no `>>` and no
    /// such line; callers keep their old handling.
    pub(super) fn dict_end(&mut self, open: usize) -> StringEnd {
        if !self.unclosed_dicts.as_ref().is_some_and(|record| record.holds(open)) {
            match scan_dictionary(self.data, open) {
                DictScan::Closed(end) => return StringEnd::Closed(end),
                DictScan::Open(record) => self.unclosed_dicts = Some(record),
            }
        }
        match self.unclosed_dicts.as_ref().and_then(|record| record.string) {
            // A string that never closes ends the dictionary at its own stop line, whatever lines come before it.
            Some(string) => match recovery_end(self.data, string) {
                StringEnd::Recovered(end) => StringEnd::Recovered(end),
                _ => StringEnd::Unclosed,
            },
            None => self.open_recovery_end(open, open + 2),
        }
    }

    /// Where the hex string that opens with `<` at `data[open]` (not `<<`) ends.
    ///
    /// `Closed(end)`: after the next `>`, however far it lies. `Recovered(end)` and `Unclosed` as for
    /// [`Self::dict_end`], with the window counted from the `<`.
    pub(super) fn hex_string_end(&mut self, open: usize) -> StringEnd {
        match self.closing_hex_end(open) {
            Some(end) => StringEnd::Closed(end),
            None => self.open_recovery_end(open, open + 1),
        }
    }

    /// The index after the first `>` that follows the `<` at `data[open]`, or `None` when the data ends first.
    /// The first failure records that no `>` is left from there on, so a later question costs nothing.
    fn closing_hex_end(&mut self, open: usize) -> Option<usize> {
        if self.no_gt_from.is_some_and(|from| open + 1 >= from) {
            return None;
        }
        let end = closing_hex_end(self.data, open);
        if end.is_none() {
            self.no_gt_from = Some(open + 1);
        }
        end
    }

    /// Where a dictionary or hex string that never closes ends: `Recovered` at the first stop line that lies
    /// wholly within `STRING_RECOVERY_LOOKAHEAD` bytes of the opener at `data[open]`, else `Unclosed`. The scan
    /// starts at `from`, after the opener. It passes closed strings, hex strings and comments whole, so a line
    /// inside one is never a stop line; the lines of a string that never closes are stop line candidates, as for
    /// the string itself.
    fn open_recovery_end(&mut self, open: usize, from: usize) -> StringEnd {
        let data = self.data;
        let window_end = data.len().min(open + STRING_RECOVERY_LOOKAHEAD + 1);
        let mut i = from;
        while i < window_end {
            count_scan_step();
            match data[i] {
                b'%' => i = skip_comment(data, i),
                b'(' => i = closing_paren_end(data, i).unwrap_or(i + 1),
                b'<' if data.get(i + 1) == Some(&b'<') => i += 2,
                b'<' => i = self.closing_hex_end(i).unwrap_or(i + 1),
                b'\r' | b'\n' => {
                    i += if data[i] == b'\r' && data.get(i + 1) == Some(&b'\n') {
                        2
                    } else {
                        1
                    };
                    if i - open <= STRING_RECOVERY_LOOKAHEAD && is_stop_line_in_window(data, i, window_end) {
                        return StringEnd::Recovered(i);
                    }
                }
                _ => i += 1,
            }
        }
        StringEnd::Unclosed
    }

    pub(super) fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Where the literal string that opens at `data[open]` ends; the same answer as [`literal_string_end`].
    pub(super) fn end(&mut self, open: usize) -> StringEnd {
        let recorded = self.unclosed.as_ref().is_some_and(|record| open >= record.from);
        if recorded && self.unclosed.as_ref().is_some_and(|record| record.holds(open)) {
            return recovery_end(self.data, open);
        }
        if let Some(end) = closing_paren_end(self.data, open) {
            return StringEnd::Closed(end);
        }
        if !recorded {
            self.unclosed = Some(UnclosedParens::after(self.data, open));
        }
        recovery_end(self.data, open)
    }
}

/// A string at `from` that reaches the end of the data unclosed, and every later `(` whose string does the same.
///
/// A string that opens at a later `(` is read from the byte after it, and the scan from `from` also passes that
/// byte whether the `(` was escaped in it or not. Both scans read the same escapes from there on, so the later
/// string closes at the first `)` that closes the innermost unescaped `(` open at its start.
struct UnclosedParens {
    from: usize,
    parens: Vec<usize>,
}

impl UnclosedParens {
    fn after(data: &[u8], from: usize) -> Self {
        let mut open: Vec<usize> = Vec::new();
        let mut escaped: Vec<(usize, Option<usize>)> = Vec::new();
        let mut i = from + 1;
        while i < data.len() {
            count_scan_step();
            match data[i] {
                b'\\' if i + 1 < data.len() => {
                    if data[i + 1] == b'(' {
                        escaped.push((i + 1, open.last().copied()));
                    }
                    i += escape_len(data, i);
                }
                b'(' => {
                    open.push(i);
                    i += 1;
                }
                b')' => {
                    open.pop();
                    i += 1;
                }
                _ => i += 1,
            }
        }
        // `open` keeps the unescaped parens that never close, in order; an escaped one shares the fate of the
        // innermost unescaped paren open before it, or of the string at `from` when there is none. ~keep
        let shared: Vec<usize> = escaped
            .into_iter()
            .filter(|(_, with)| with.is_none_or(|with| open.binary_search(&with).is_ok()))
            .map(|(at, _)| at)
            .collect();
        let mut parens = open;
        parens.extend(shared);
        parens.sort_unstable();
        Self { from, parens }
    }

    fn holds(&self, open: usize) -> bool {
        open == self.from || self.parens.binary_search(&open).is_ok()
    }
}

/// The index after the `)` that closes the string that opens at `data[open]`, or `None` when the data ends first.
fn closing_paren_end(data: &[u8], open: usize) -> Option<usize> {
    let mut i = open + 1;
    let mut depth: u32 = 1;
    while i < data.len() {
        count_scan_step();
        match data[i] {
            b'\\' if i + 1 < data.len() => i += escape_len(data, i),
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// Where a string that opens at `data[open]` and never closes ends: `Recovered` at the first stop line that lies
/// wholly within `STRING_RECOVERY_LOOKAHEAD` bytes of the `(`, else `Unclosed`.
fn recovery_end(data: &[u8], open: usize) -> StringEnd {
    let window_end = data.len().min(open + STRING_RECOVERY_LOOKAHEAD + 1);
    let mut i = open + 1;
    while i < data.len() && i - open <= STRING_RECOVERY_LOOKAHEAD {
        count_scan_step();
        match data[i] {
            b'\\' if i + 1 < data.len() => i += escape_len(data, i),
            b'\r' | b'\n' => {
                i += if data[i] == b'\r' && data.get(i + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
                if i - open <= STRING_RECOVERY_LOOKAHEAD && is_stop_line_in_window(data, i, window_end) {
                    return StringEnd::Recovered(i);
                }
            }
            _ => i += 1,
        }
    }
    StringEnd::Unclosed
}

/// Whether the line that starts at `data[start]` is a stop line that ends before `window_end`: at a line break,
/// or at the end of the data. The check reads no byte at or past `window_end`, so the operands it holds have a
/// fixed bound whatever the line holds.
fn is_stop_line_in_window(data: &[u8], start: usize, window_end: usize) -> bool {
    let window = &data[start..window_end];
    match window.iter().position(|&b| b == b'\n' || b == b'\r') {
        Some(end) => is_stop_line(&window[..end]),
        None => window_end == data.len() && is_stop_line(window),
    }
}

/// The length of the escape at `data[i]` (a `\` with a byte after it). A backslash before a line break escapes the
/// whole break, so the next line does not start there.
fn escape_len(data: &[u8], i: usize) -> usize {
    if data[i + 1] == b'\r' && data.get(i + 2) == Some(&b'\n') {
        3
    } else {
        2
    }
}

#[cfg(test)]
thread_local! {
    /// Bytes the string scans of this module have stepped over on this thread; tests bound the work of a scanner.
    pub(super) static SCAN_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn count_scan_step() {
    #[cfg(test)]
    SCAN_STEPS.with(|steps| steps.set(steps.get() + 1));
}

/// Where the dictionary that opens with `<<` at `data[open]` ends, as [`StringEnds::dict_end`] answers; for a
/// scanner that keeps no [`StringEnds`] for its stream.
pub(super) fn dict_end(data: &[u8], open: usize) -> StringEnd {
    StringEnds::new(data).dict_end(open)
}

/// Where the hex string that opens with `<` at `data[open]` ends, as [`StringEnds::hex_string_end`] answers; for a
/// scanner that keeps no [`StringEnds`] for its stream.
pub(super) fn hex_string_end(data: &[u8], open: usize) -> StringEnd {
    StringEnds::new(data).hex_string_end(open)
}

/// The index after the first `>` that follows the `<` at `data[open]`, or `None` when the data ends first.
fn closing_hex_end(data: &[u8], open: usize) -> Option<usize> {
    let mut i = open + 1;
    while i < data.len() {
        count_scan_step();
        if data[i] == b'>' {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

/// A dictionary at `from` that reaches the end of the data unclosed, and every `<<` after it that never closes
/// either.
///
/// The scan from a `<<` reads each token after it the same way whatever came before, so the `<<` still open at
/// the end of the scan from `from` are the ones that never close: a later question about one of them needs no
/// scan to the end of the data.
struct UnclosedDicts {
    openers: Vec<usize>,
    /// The first string of the scan that never closes, which ends every dictionary of `openers` at its stop line.
    string: Option<usize>,
}

impl UnclosedDicts {
    fn holds(&self, open: usize) -> bool {
        self.openers.binary_search(&open).is_ok()
    }
}

enum DictScan {
    Closed(usize),
    Open(UnclosedDicts),
}

/// Scan the dictionary that opens at `data[open]` to its `>>`, or to the end of the data. A string, a hex string
/// or a comment inside the dictionary is skipped whole; a string or hex string that never closes holds the rest
/// of the data, so every dictionary open at that point stays open.
fn scan_dictionary(data: &[u8], open: usize) -> DictScan {
    let mut openers = vec![open];
    let mut string = None;
    let mut pos = open + 2;
    while pos < data.len() {
        count_scan_step();
        match data[pos] {
            b'<' if data.get(pos + 1) == Some(&b'<') => {
                openers.push(pos);
                pos += 2;
            }
            b'>' if data.get(pos + 1) == Some(&b'>') => {
                openers.pop();
                pos += 2;
                if openers.is_empty() {
                    return DictScan::Closed(pos);
                }
            }
            b'%' => pos = skip_comment(data, pos),
            b'(' => match closing_paren_end(data, pos) {
                Some(end) => pos = end,
                None => {
                    string = Some(pos);
                    break;
                }
            },
            b'<' => match closing_hex_end(data, pos) {
                Some(end) => pos = end,
                None => break,
            },
            _ => pos += 1,
        }
    }
    DictScan::Open(UnclosedDicts { openers, string })
}

/// The end of the `%` comment that starts at `data[i]`: the index of its line break, or the end of the data.
///
/// Outside a string every scanner reads a comment as white space, so a `(`, `)` or `]` in it opens or closes
/// nothing.
pub(super) fn skip_comment(data: &[u8], i: usize) -> usize {
    data[i..]
        .iter()
        .position(|&b| matches!(b, b'\r' | b'\n'))
        .map_or(data.len(), |p| i + p)
}

/// The length to skip after a parse error at `input[0]`: to the end of a recovered string, dictionary or hex
/// string, else one byte.
pub(super) fn resync_len(input: &[u8]) -> usize {
    let end = match input.first() {
        Some(b'(') => literal_string_end(input, 0),
        Some(b'<') if input.get(1) == Some(&b'<') => dict_end(input, 0),
        Some(b'<') => hex_string_end(input, 0),
        _ => return 1,
    };
    match end {
        StringEnd::Recovered(end) => end,
        StringEnd::Closed(_) | StringEnd::Unclosed => 1,
    }
}

/// Whether `line` (one line, without its line break) holds a complete content operator: the content parser's own
/// objects as operands, then an operator that the strict operand rules accept with those operands. A line that
/// opens a string, array or dictionary it does not close on the line, or holds a word that is not an operator, is
/// not a stop line; a `%` comment on the line hides everything after it.
fn is_stop_line(line: &[u8]) -> bool {
    let mut input = line;
    let mut operands: Vec<Object> = Vec::new();
    loop {
        let Ok((next, _)) = skip_ws(input) else {
            return false;
        };
        let Some(&first) = next.first() else {
            return false;
        };
        if is_operator_start(first) {
            return parse_operator_name(next).is_ok_and(|(_, name)| is_stop_operator(name, &operands));
        }
        let Ok((next, object)) = parse_strict_object(next) else {
            return false;
        };
        operands.push(object);
        input = next;
    }
}

/// Whether `name` with `operands` is an operator that ends an unclosed string.
///
/// The strict operand rules decide every operator they know. `TJ` also needs a string in its array, so that a
/// stop line shows text. The operators the strict rules do not list keep their operand count: one or more for
/// the colour setters `sc SC scn SCN`, none for `BI BX EX`, and the fixed count otherwise.
fn is_stop_operator(name: &str, operands: &[Object]) -> bool {
    match name {
        "TJ" => {
            strict_operands(name, operands)
                && operands[0]
                    .as_array()
                    .is_some_and(|array| array.iter().any(|value| matches!(value, Object::String(_))))
        }
        "sc" | "SC" | "scn" | "SCN" => !operands.is_empty(),
        "BI" | "BX" | "EX" => operands.is_empty(),
        "cs" | "CS" | "sh" | "MP" | "DP" => fixed_arity(name) == Some(operands.len()),
        _ => strict_operands(name, operands),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The index of the first byte of `needle` in `data`.
    fn at(data: &[u8], needle: &str) -> usize {
        data.windows(needle.len())
            .position(|w| w == needle.as_bytes())
            .unwrap_or_else(|| panic!("{needle:?} not in the data"))
    }

    /// `(broken text` plus a line break and `line`: where the string ends, with `line` the only candidate.
    fn end_with_line(line: &str) -> StringEnd {
        let data = format!("(broken text\n{line}\nplain words\n");
        literal_string_end(data.as_bytes(), 0)
    }

    fn is_stop(line: &str) -> bool {
        end_with_line(line) == StringEnd::Recovered("(broken text\n".len())
    }

    /// The rule in one pass, as the module first wrote it: the reference for the split scans and the record.
    fn one_pass_end(data: &[u8], open: usize) -> StringEnd {
        let window_end = data.len().min(open + STRING_RECOVERY_LOOKAHEAD + 1);
        let mut i = open + 1;
        let mut depth: u32 = 1;
        let mut stop: Option<usize> = None;
        while i < data.len() {
            match data[i] {
                b'\\' if i + 1 < data.len() => i += escape_len(data, i),
                b'(' => {
                    depth += 1;
                    i += 1;
                }
                b')' => {
                    depth -= 1;
                    i += 1;
                    if depth == 0 {
                        return StringEnd::Closed(i);
                    }
                }
                b'\r' | b'\n' => {
                    if data[i] == b'\r' && data.get(i + 1) == Some(&b'\n') {
                        i += 1;
                    }
                    i += 1;
                    if stop.is_none()
                        && i - open <= STRING_RECOVERY_LOOKAHEAD
                        && is_stop_line_in_window(data, i, window_end)
                    {
                        stop = Some(i);
                    }
                }
                _ => i += 1,
            }
        }
        stop.map_or(StringEnd::Unclosed, StringEnd::Recovered)
    }

    #[test]
    fn every_string_of_generated_streams_ends_where_the_one_pass_rule_ends_it() {
        // Streams of parens, escapes, line breaks and stop lines. The record answers each `(` in increasing order,
        // as a scanner asks, and again from the start, as a second scanner of the same stream asks.
        let pieces: [&[u8]; 9] = [
            b"(",
            b")",
            b"\\(",
            b"\\)",
            b"\\\\",
            b"\\\r\n",
            b"\n0 0 m\n",
            b"\r\nx",
            b" a ",
        ];
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        for _ in 0..3000 {
            let mut data = Vec::new();
            for _ in 0..24 {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                data.extend_from_slice(pieces[(seed >> 33) as usize % pieces.len()]);
            }
            let opens: Vec<usize> = (0..data.len()).filter(|&i| data[i] == b'(').collect();
            let mut strings = StringEnds::new(&data);
            for &open in opens.iter().chain(&opens) {
                let want = one_pass_end(&data, open);
                assert_eq!(
                    literal_string_end(&data, open),
                    want,
                    "{:?} at {open}",
                    String::from_utf8_lossy(&data)
                );
                assert_eq!(
                    strings.end(open),
                    want,
                    "{:?} at {open}",
                    String::from_utf8_lossy(&data)
                );
            }
        }
    }

    #[test]
    fn closed_string_ends_at_its_matching_paren() {
        let data = b"(ab (c) d\\) e) tail";
        assert_eq!(literal_string_end(data, 0), StringEnd::Closed(at(data, " tail")));
    }

    #[test]
    fn closed_string_is_never_cut_by_operator_lines() {
        let data = b"(line one\nBT\n0 0 m\nq\nline two) Tj\n";
        assert_eq!(literal_string_end(data, 0), StringEnd::Closed(at(data, " Tj")));
    }

    #[test]
    fn closed_string_longer_than_the_cap_is_never_cut() {
        let mut data = b"(".to_vec();
        data.extend(std::iter::repeat_n(b'x', 40_000));
        data.extend_from_slice(b"\n0 0 m\n");
        data.extend(std::iter::repeat_n(b'y', 10));
        data.push(b')');
        assert_eq!(literal_string_end(&data, 0), StringEnd::Closed(data.len()));
    }

    #[test]
    fn percent_inside_a_string_is_text() {
        let data = b"(50 % off ) Tj";
        assert_eq!(literal_string_end(data, 0), StringEnd::Closed(at(data, " Tj")));
    }

    #[test]
    fn unclosed_string_at_end_of_data_without_stop_line_is_unclosed() {
        assert_eq!(literal_string_end(b"(broken words\nplain\n", 0), StringEnd::Unclosed);
        assert_eq!(literal_string_end(b"(", 0), StringEnd::Unclosed);
    }

    #[test]
    fn stop_line_ends_the_string_at_its_first_byte() {
        let data = b"(broken words\n3 4 m\n(x) Tj\n";
        assert_eq!(literal_string_end(data, 0), StringEnd::Recovered(at(data, "3 4 m")));
    }

    #[test]
    fn first_stop_line_wins() {
        let data = b"(broken\n3 4 m\n5 6 l\n";
        assert_eq!(literal_string_end(data, 0), StringEnd::Recovered(at(data, "3 4 m")));
    }

    #[test]
    fn nested_unclosed_strings_end_at_the_stop_line() {
        let data = b"((((broken\nQ\n";
        assert_eq!(literal_string_end(data, 0), StringEnd::Recovered(at(data, "Q")));
    }

    #[test]
    fn stop_line_holds_its_operands_on_its_own_line() {
        // The operands and the operator sit on different lines, so no line before `BT` is a stop line. ~keep
        for split in ["0.5\nsc", "0.1 0.2\n0.3 rg", "10 20\nTd", "3 4\nm"] {
            let data = format!("(broken\n{split}\nBT /F1 10 Tf (A) Tj ET\n");
            let data = data.as_bytes();
            assert_eq!(
                literal_string_end(data, 0),
                StringEnd::Recovered(at(data, "BT")),
                "{split:?}"
            );
        }
    }

    /// Every line must end an unclosed string at its own first byte.
    fn assert_all_stop(lines: &[&str]) {
        for line in lines {
            assert!(
                is_stop(line),
                "{line:?} must stop an unclosed string, got {:?}",
                end_with_line(line)
            );
        }
    }

    #[test]
    fn path_operators_stop_the_string() {
        assert_all_stop(&[
            "5 6 m",
            "5 6 l",
            "1 2 3 4 5 6 c",
            "1 2 3 4 v",
            "1 2 3 4 y",
            "1 2 3 4 re",
            "h",
            "S",
            "s",
            "f",
            "F",
            "f*",
            "B",
            "B*",
            "b",
            "b*",
            "n",
            "W",
            "W*",
        ]);
    }

    #[test]
    fn graphics_state_operators_stop_the_string() {
        assert_all_stop(&[
            "q",
            "Q",
            "1 0 0 1 10 20 cm",
            "2 w",
            "1 J",
            "1 j",
            "10 M",
            "[3 2] 0 d",
            "/Perceptual ri",
            "50 i",
            "/GS0 gs",
        ]);
    }

    #[test]
    fn text_operators_stop_the_string() {
        assert_all_stop(&[
            "BT",
            "ET",
            "2 Tc",
            "2 Tw",
            "90 Tz",
            "14 TL",
            "/F1 12 Tf",
            "1 Tr",
            "3 Ts",
            "0 -14 Td",
            "0 -14 TD",
            "1 0 0 1 5 5 Tm",
            "T*",
        ]);
    }

    #[test]
    fn colour_operators_stop_the_string() {
        assert_all_stop(&[
            "/Cs1 CS",
            "/Cs1 cs",
            "0.1 SC",
            "0.1 0.2 0.3 sc",
            "0.1 0.2 0.3 SCN",
            "0.1 0.2 0.3 scn",
            "0.5 G",
            "0.5 g",
            "1 0 0 RG",
            "1 0 0 rg",
            "1 0 0 0 K",
            "1 0 0 0 k",
        ]);
    }

    #[test]
    fn colour_operators_without_an_operand_are_text() {
        for line in ["sc", "SC", "scn", "SCN"] {
            assert!(!is_stop(line), "{line:?} has no operand, so it is no stop line");
        }
    }

    #[test]
    fn marked_content_and_object_operators_stop_the_string() {
        assert_all_stop(&[
            "/Artifact BMC",
            "/Span <</MCID 0>> BDC",
            "EMC",
            "/Tag MP",
            "/Tag <</K 1>> DP",
            "BX",
            "EX",
            "/Sh0 sh",
            "/Im0 Do",
            "BI",
        ]);
    }

    #[test]
    fn show_operators_with_a_string_stop_the_string() {
        assert_all_stop(&[
            "(shown) Tj",
            "[ (shown) -5 ( array) ] TJ",
            "(shown) '",
            "1 2 (shown) \"",
        ]);
    }

    #[test]
    fn show_operators_with_a_hex_string_stop_the_string() {
        assert_all_stop(&[
            "<4142> Tj",
            "[ <41> -5 <42> ] TJ",
            "[ (a) <42> ] TJ",
            "<4142> '",
            "1 2 <4142> \"",
        ]);
    }

    #[test]
    fn show_operators_with_wrong_operands_do_not_stop_the_string() {
        let lines = [
            "(junk) 1 2 Tj", // extra operands after the string
            "1 (junk) Tj",   // an extra operand before the string
            "(a) (b) Tj",    // two strings
            "(junk) TJ",     // TJ takes an array
            "[ (a) ] Tj",    // Tj takes a string
            "(junk) 1 '",    // an extra operand
            "(junk) \"",     // a string without the two spacings
            "1 (junk) 2 \"", // the string is not last
            "[ (a) /N ] TJ", // a name in a TJ array
            "[ <41 ] TJ",    // a hex string that does not close
            "<41> 5 Tj",     // an extra operand after a hex string
            "/F1 (x) Tf",    // a string where Tf takes a number
            "(x) 0 m",       // a string where m takes a number
        ];
        for line in lines {
            assert_eq!(
                end_with_line(line),
                StringEnd::Unclosed,
                "{line:?} must not stop an unclosed string"
            );
        }
    }

    #[test]
    fn a_comment_hides_the_rest_of_a_candidate_line() {
        let lines = [
            "[(junk) % ] TJ", // the `]` and the operator are in the comment
            "(junk) % Tj",    // the operator is in the comment
            "3 4 % m",        // the operator is in the comment
            "% 3 4 m",        // the whole line is a comment
        ];
        for line in lines {
            assert_eq!(
                end_with_line(line),
                StringEnd::Unclosed,
                "{line:?} must not stop an unclosed string"
            );
        }
        assert_all_stop(&["3 4 m % a comment after the operator", "[ (a) ] TJ % ] TJ"]);
    }

    #[test]
    fn a_line_without_its_own_operands_does_not_stop_the_string() {
        let lines = [
            "5 m",       // too few operands
            "1 2 3 m",   // too many operands
            "2020 s",    // an operator that takes none
            "1 q",       //
            "12 apples", // not an operator
            "(shown) and more",
            "(shown Tj", // a string that does not close on its line
            "Tj",        // a show operator with no string
            "5 Tj",      // a show operator with no string
            "[ 1 2 ] TJ",
            "[ (shown ] TJ",  // a string in an array that does not close
            "[ (a ] 5 m",     // a string in an array that does not close, then an operator
            "[ (a) TJ",       // an array that does not close
            "/P << /K 1 BDC", // a dictionary that does not close
            "<abc Do",        // a hex string that does not close
            "/Im0 /Im1 Do",
            "0.5 0.5 0.5 g",
            "% comment",
            "plain words",
            "",
        ];
        for line in lines {
            assert_eq!(
                end_with_line(line),
                StringEnd::Unclosed,
                "{line:?} must not stop an unclosed string"
            );
        }
    }

    #[test]
    fn stop_line_may_start_after_leading_white_space() {
        assert!(is_stop("  \t5 6 m"));
    }

    #[test]
    fn stop_line_inside_the_cap_ends_the_string() {
        let mut data = b"(".to_vec();
        data.extend(std::iter::repeat_n(b'x', STRING_RECOVERY_LOOKAHEAD - 8));
        data.push(b'\n');
        let start = data.len();
        assert!(start < STRING_RECOVERY_LOOKAHEAD);
        data.extend_from_slice(b"3 4 m\n");
        assert_eq!(literal_string_end(&data, 0), StringEnd::Recovered(start));
    }

    #[test]
    fn stop_line_exactly_at_the_cap_ends_the_string() {
        // The last byte of the window is the whole stop line, and the data ends after it. ~keep
        let mut data = b"(".to_vec();
        data.extend(std::iter::repeat_n(b'x', STRING_RECOVERY_LOOKAHEAD - 2));
        data.push(b'\n');
        assert_eq!(data.len(), STRING_RECOVERY_LOOKAHEAD);
        data.push(b'q');
        assert_eq!(
            literal_string_end(&data, 0),
            StringEnd::Recovered(STRING_RECOVERY_LOOKAHEAD)
        );
    }

    /// `(`, filler, then the stop line `3 4 m` whose line break sits at `break_at`, then more lines.
    fn stop_line_with_break_at(break_at: usize) -> Vec<u8> {
        let mut data = b"(".to_vec();
        data.extend(std::iter::repeat_n(b'x', break_at - "\n3 4 m".len() - 1));
        data.extend_from_slice(b"\n3 4 m");
        assert_eq!(data.len(), break_at);
        data.extend_from_slice(b"\nplain words\n");
        data
    }

    #[test]
    fn stop_line_whose_break_is_the_last_byte_of_the_window_ends_the_string() {
        let data = stop_line_with_break_at(STRING_RECOVERY_LOOKAHEAD);
        assert_eq!(literal_string_end(&data, 0), StringEnd::Recovered(at(&data, "3 4 m")));
    }

    #[test]
    fn stop_line_whose_break_is_past_the_window_leaves_the_string_unclosed() {
        let data = stop_line_with_break_at(STRING_RECOVERY_LOOKAHEAD + 1);
        assert!(at(&data, "3 4 m") < STRING_RECOVERY_LOOKAHEAD);
        assert_eq!(literal_string_end(&data, 0), StringEnd::Unclosed);
    }

    #[test]
    fn stop_line_check_reads_only_the_window_after_the_paren() {
        // A colour setter takes any number of operands, so only the bytes read decide this 2 MB line. ~keep
        let mut data = b"(broken\n".to_vec();
        data.extend(std::iter::repeat_n(*b"0.5 ", 500_000).flatten());
        data.extend_from_slice(b"sc\nplain words\n");
        assert_eq!(literal_string_end(&data, 0), StringEnd::Unclosed);
        let mut data = b"(broken\n".to_vec();
        data.extend(std::iter::repeat_n(*b"0.5 ", 8_000).flatten());
        data.extend_from_slice(b"sc\nplain words\n");
        assert_eq!(literal_string_end(&data, 0), StringEnd::Recovered(at(&data, "0.5")));
    }

    #[test]
    fn stop_line_one_byte_past_the_cap_leaves_the_string_unclosed() {
        let mut data = b"(".to_vec();
        data.extend(std::iter::repeat_n(b'x', STRING_RECOVERY_LOOKAHEAD - 1));
        data.push(b'\n');
        assert_eq!(data.len(), STRING_RECOVERY_LOOKAHEAD + 1);
        data.extend_from_slice(b"3 4 m\n");
        assert_eq!(literal_string_end(&data, 0), StringEnd::Unclosed);
    }

    #[test]
    fn cap_counts_from_the_open_paren_not_from_the_data_start() {
        let mut data = vec![b' '; 5_000];
        let open = data.len();
        data.push(b'(');
        data.extend(std::iter::repeat_n(b'x', STRING_RECOVERY_LOOKAHEAD - 7));
        data.push(b'\n');
        let start = data.len();
        data.extend_from_slice(b"3 4 m\n");
        assert_eq!(data.len() - 1, open + STRING_RECOVERY_LOOKAHEAD);
        assert_eq!(literal_string_end(&data, open), StringEnd::Recovered(start));
    }

    #[test]
    fn closing_paren_beyond_the_cap_still_closes_the_string() {
        let mut data = b"(".to_vec();
        data.extend_from_slice(b"\n3 4 m\n");
        data.extend(std::iter::repeat_n(b'x', STRING_RECOVERY_LOOKAHEAD + 10));
        data.push(b')');
        assert_eq!(literal_string_end(&data, 0), StringEnd::Closed(data.len()));
    }

    #[test]
    fn escaped_line_break_does_not_start_a_line() {
        let data = b"(broken \\\n3 4 m\nplain\n";
        assert_eq!(literal_string_end(data, 0), StringEnd::Unclosed);
        let data = b"(broken \\\r\n3 4 m\nplain\n";
        assert_eq!(literal_string_end(data, 0), StringEnd::Unclosed);
        let data = b"(broken \\\r3 4 m\nplain\n";
        assert_eq!(literal_string_end(data, 0), StringEnd::Unclosed);
    }

    #[test]
    fn escaped_paren_does_not_close_the_string() {
        let data = b"(broken \\)\n3 4 m\n";
        assert_eq!(literal_string_end(data, 0), StringEnd::Recovered(at(data, "3 4 m")));
    }

    #[test]
    fn carriage_return_and_crlf_start_a_line() {
        let data = b"(broken\r3 4 m\r";
        assert_eq!(literal_string_end(data, 0), StringEnd::Recovered(at(data, "3 4 m")));
        let data = b"(broken\r\n3 4 m\r\n";
        assert_eq!(literal_string_end(data, 0), StringEnd::Recovered(at(data, "3 4 m")));
    }

    #[test]
    fn a_stop_line_does_not_cut_a_string_that_closes_later() {
        let data = b"(broken\n3 4 m\nmore text) Tj\n";
        assert_eq!(literal_string_end(data, 0), StringEnd::Closed(at(data, " Tj")));
    }

    #[test]
    fn resync_skips_to_the_end_of_a_recovered_string_else_one_byte() {
        let data = b"(broken words\n3 4 m\n";
        assert_eq!(resync_len(data), at(data, "3 4 m"));
        assert_eq!(resync_len(b"(broken words\nplain\n"), 1);
        assert_eq!(resync_len(b"(closed) Tj"), 1);
        assert_eq!(resync_len(b"xyz"), 1);
        assert_eq!(resync_len(b"x\n3 4 m\n"), 1);
        assert_eq!(resync_len(b""), 1);
    }

    #[test]
    fn comment_ends_at_the_line_break_or_the_data_end() {
        let data = b"[ 3 % ] (\n 2 ]";
        assert_eq!(skip_comment(data, at(data, "%")), at(data, "\n"));
        assert_eq!(skip_comment(b"% no break", 0), b"% no break".len());
        assert_eq!(skip_comment(b"%a\rb", 0), 2);
    }

    #[test]
    fn a_stop_line_far_beyond_the_cap_leaves_the_string_unclosed() {
        // Without the cap the stop line at the end would end the string. Each stray paren of a stream would then
        // cost a scan to that line, so the cost of a stream grows with the square of its length.
        let mut data = b"(broken text\n".to_vec();
        data.extend(std::iter::repeat_n(*b"filler words\n", 6000).flatten());
        data.extend_from_slice(b"3 4 m\n");
        assert!(data.len() > 2 * STRING_RECOVERY_LOOKAHEAD);
        assert_eq!(literal_string_end(&data, 0), StringEnd::Unclosed);
    }
}
