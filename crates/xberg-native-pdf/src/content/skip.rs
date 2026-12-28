//! String and comment rules that every content stream scanner shares: where a literal string, a dictionary or a hex
//! string ends, even when it never closes, and where a `%` comment ends. Strict audit parsing and the object lexer
//! do not use this module; they refuse an unclosed string, dictionary or hex string.

use super::parser::{fixed_arity, is_operator_start, parse_operator_name, strict_operands};
use crate::lexer::skip_ws;
use crate::object::Object;
use crate::parser::parse_strict_object;
use std::collections::{BTreeMap, BTreeSet};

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
/// kind of record: the `<<` that never close, and the point after which no `>` is left. The `<<` are kept by
/// offset, so a question about one costs a lookup however many of them the stream holds.
///
/// A dictionary or hex string that never closes reads up to the recovery lookahead for its stop line, and the
/// next one that never closes reads most of the same bytes again; a run of `<<` read from both parities has no
/// single record. The walks to a stop line and the scans of dictionaries share a budget of
/// `RECOVERY_SCAN_BUDGET_PER_BYTE` bytes for each byte of the stream; where a caller read no dictionary before
/// this module, a scan after that answers `Unclosed`, as a stream with no stop line does. A string that never
/// closes ends at its stop line at any budget, except in the walk of a dictionary at such a caller; the stop
/// line comes from one index of the stream's stop lines, so a run of such strings reads each line once.
pub(super) struct StringEnds<'a> {
    data: &'a [u8],
    unclosed: Option<UnclosedParens>,
    /// Each `<<` that a scan found never to close, with the first string of that scan that never closes.
    unclosed_dicts: BTreeMap<usize, Option<usize>>,
    /// Each `[` that an array scan found never to close.
    unclosed_arrays: BTreeSet<usize>,
    no_gt_from: Option<usize>,
    /// No white space followed by the `EI` of an inline image starts at or after this offset.
    no_ei_from: Option<usize>,
    /// The last search for a `>` that found one, with the byte it starts at: no `>` lies between the two, so
    /// a later hex string whose search starts in that range finds the same `>` without reading it again.
    gt_after: Option<(usize, usize)>,
    recovery_scanned: usize,
    stop_lines: StopLines,
}

/// The bytes the recovery scans of a dictionary or hex string may read for each byte of the stream, together.
const RECOVERY_SCAN_BUDGET_PER_BYTE: usize = 8;

impl<'a> StringEnds<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            unclosed: None,
            unclosed_dicts: BTreeMap::new(),
            unclosed_arrays: BTreeSet::new(),
            no_gt_from: None,
            no_ei_from: None,
            gt_after: None,
            recovery_scanned: 0,
            stop_lines: StopLines::default(),
        }
    }

    /// Whether the recovery scans have used their budget, so that the next one answers `Unclosed` unread.
    fn recovery_budget_spent(&self) -> bool {
        self.recovery_scanned >= RECOVERY_SCAN_BUDGET_PER_BYTE.saturating_mul(self.data.len())
    }

    /// Where the dictionary that opens with `<<` at `data[open]` ends.
    ///
    /// `Closed(end)`: the matching `>>`, when it lies within the bytes that the recovery budget has left after the
    /// `<<`, however far past the lookahead that is; a `>>` or `<<` inside a closed string, a hex string or a `%`
    /// comment counts for nothing. Past that budget the answer is `Unclosed` without a read, even for a dictionary
    /// that closes, and nothing is cut. A dictionary that never closes ends at the first stop line that lies
    /// wholly within `STRING_RECOVERY_LOOKAHEAD` bytes of the `<<`: `Recovered` at its start, and the bytes between
    /// are dropped. If a string that never closes comes first, inside that distance, the string ends the dictionary
    /// at its own stop line, as [`literal_string_end`] finds it, with the window counted from the `(`. If the first
    /// stop line ends past that distance (a line too long to judge within it counts as one), or neither comes
    /// within it, the answer is `Unclosed`, and callers keep their old handling.
    pub(super) fn dict_end(&mut self, open: usize) -> StringEnd {
        self.dict_end_as(open, BaseRead::Nothing)
    }

    /// [`Self::dict_end`] at a call site that read what `base` names before this module: the budget never refuses
    /// that read, and a walk that the budget ends answers as that read did.
    pub(super) fn dict_end_as(&mut self, open: usize, base: BaseRead) -> StringEnd {
        count_scan_step();
        if !self.unclosed_dicts.contains_key(&open) {
            match self.scan_dictionary(open, base == BaseRead::Nothing) {
                DictScan::Closed(end) => return StringEnd::Closed(end),
                // The `<<` of every scan are kept: a run of `<<` read from both parities has one scan for each.
                // Two scans that hold the same `<<` read alike from it on, so both name the same string. ~keep
                DictScan::Open { openers, string } => {
                    self.unclosed_dicts
                        .extend(openers.into_iter().map(|opener| (opener, string)));
                }
                // The refused scan spent what was left, so the walk below reads nothing and answers
                // `OutOfBudget`. ~keep
                DictScan::OutOfBudget => {}
            }
        }
        let string = self.unclosed_dicts.get(&open).copied().flatten();
        match self.open_recovery_end(open, open + 2, string.unwrap_or(usize::MAX)) {
            Walk::StopLine(end) => StringEnd::Recovered(end),
            Walk::Paren(string) => self.string_end(string, base != BaseRead::ToCloseAndString),
            Walk::OutOfBudget if base == BaseRead::ToCloseAndString => {
                string.map_or(StringEnd::Unclosed, |string| self.string_end(string, false))
            }
            Walk::OutOfBudget | Walk::Nothing => StringEnd::Unclosed,
        }
    }

    /// Where the hex string that opens with `<` at `data[open]` (not `<<`) ends.
    ///
    /// `Closed(end)`: after the next `>`, however far it lies. `Recovered(end)` and `Unclosed` as for
    /// [`Self::dict_end`], with the window counted from the `<`.
    pub(super) fn hex_string_end(&mut self, open: usize) -> StringEnd {
        match self.closing_hex_end(open) {
            Some(end) => StringEnd::Closed(end),
            None => match self.open_recovery_end(open, open + 1, usize::MAX) {
                Walk::StopLine(end) => StringEnd::Recovered(end),
                Walk::Paren(_) | Walk::Nothing | Walk::OutOfBudget => StringEnd::Unclosed,
            },
        }
    }

    /// The index after the first `>` that follows the `<` at `data[open]`, or `None` when the data ends first.
    /// The first failure records that no `>` is left from there on, so a later question costs nothing.
    fn closing_hex_end(&mut self, open: usize) -> Option<usize> {
        let from = open + 1;
        if let Some((searched_from, gt)) = self.gt_after
            && from >= searched_from
            && from <= gt
        {
            return Some(gt + 1);
        }
        if self.no_gt_from.is_some_and(|no_gt_from| from >= no_gt_from) {
            return None;
        }
        let end = closing_hex_end(self.data, open);
        match end {
            Some(end) => self.gt_after = Some((from, end - 1)),
            None => self.no_gt_from = Some(from),
        }
        end
    }

    /// Where the walk from a dictionary or hex string that never closes ends, line by line from `from`, after the
    /// opener at `data[open]`, inside the `STRING_RECOVERY_LOOKAHEAD` bytes after it. The walk passes closed
    /// strings, hex strings and comments whole, so a line inside one is never a stop line. It ends at the first
    /// stop line, judged as a whole line even when it holds the `(` at `stop_before`: `StopLine` when the line ends
    /// inside the window, `Nothing` when it ends past it. A line that runs past the window and does not end within
    /// the lookahead from its own start cannot be judged, and also gives `Nothing`. It ends at `Paren` when it
    /// reaches `stop_before` first, inside the window, at `Nothing` when the window ends first, and at
    /// `OutOfBudget` when the scan budget ends first.
    fn open_recovery_end(&mut self, open: usize, from: usize, stop_before: usize) -> Walk {
        let data = self.data;
        let window_end = data.len().min(open + STRING_RECOVERY_LOOKAHEAD + 1);
        let allowed = RECOVERY_SCAN_BUDGET_PER_BYTE
            .saturating_mul(data.len())
            .saturating_sub(self.recovery_scanned);
        let mut i = from;
        let mut end = Walk::Nothing;
        let mut crossing = false;
        while i < window_end.min(stop_before) && i - from < allowed {
            count_scan_step();
            match data[i] {
                b'%' => i = skip_comment(data, i),
                b'(' => i = self.closing_paren_end(i).unwrap_or(i + 1),
                b'<' if data.get(i + 1) == Some(&b'<') => i += 2,
                b'<' => i = self.closing_hex_end(i).unwrap_or(i + 1),
                b'\r' | b'\n' => {
                    // The `\n` of a `\r\n` starts an empty line, which is no stop line, so each byte of a line
                    // break may count as one break. ~keep
                    i += 1;
                    if is_stop_line_in_window(data, i, window_end) {
                        end = Walk::StopLine(i);
                        break;
                    }
                    // A line too long to judge within the lookahead counts as a stop line past the window. ~keep
                    let line_end = data.len().min(i + STRING_RECOVERY_LOOKAHEAD + 1);
                    if is_stop_line_in_window(data, i, line_end) || !line_ends_before(data, i, line_end) {
                        crossing = true;
                        break;
                    }
                }
                _ => i += 1,
            }
        }
        self.recovery_scanned += i - from;
        if matches!(end, Walk::Nothing) && !crossing && i < window_end.min(stop_before) {
            end = Walk::OutOfBudget;
        }
        if !crossing && stop_before < window_end && i >= stop_before {
            end = Walk::Paren(stop_before);
        }
        end
    }

    /// Scan the dictionary that opens at `data[open]` to its `>>`, or to the end of the data. A string, a hex
    /// string or a comment inside the dictionary is skipped whole; a string or hex string that never closes holds
    /// the rest of the data, so every dictionary open at that point stays open.
    /// When `budgeted`, a scan that would read past the budget answers `OutOfBudget`.
    fn scan_dictionary(&mut self, open: usize, budgeted: bool) -> DictScan {
        let scan = self.scan_dictionary_within_budget(open, budgeted);
        scan.unwrap_or(DictScan::OutOfBudget)
    }

    /// [`Self::scan_dictionary`], or `None` when `budgeted` and the scan reads more than the budget that is left.
    /// The bytes it reads count against the budget, so a run of openers that no single record covers (`<<<<<<`,
    /// read from either parity) costs a bounded number of bytes for each byte of the stream.
    fn scan_dictionary_within_budget(&mut self, open: usize, budgeted: bool) -> Option<DictScan> {
        let data = self.data;
        let allowed = RECOVERY_SCAN_BUDGET_PER_BYTE
            .saturating_mul(data.len())
            .saturating_sub(self.recovery_scanned);
        let mut openers = vec![open];
        let mut string = None;
        let mut pos = open + 2;
        while pos < data.len() {
            if budgeted && pos - open > allowed {
                self.recovery_scanned += pos - open;
                return None;
            }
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
                        self.recovery_scanned += pos - open;
                        return Some(DictScan::Closed(pos));
                    }
                }
                b'%' => pos = skip_comment(data, pos),
                b'(' => match self.closing_paren_end(pos) {
                    Some(end) => pos = end,
                    None => {
                        string = Some(pos);
                        break;
                    }
                },
                b'<' => match self.closing_hex_end(pos) {
                    Some(end) => pos = end,
                    None => break,
                },
                _ => pos += 1,
            }
        }
        self.recovery_scanned += pos - open;
        Some(DictScan::Open { openers, string })
    }

    /// The index after the `)` that closes the string that opens at `data[open]`, or `None` when the data ends
    /// first. The first failure records which later `(` never close either, so a later question about one of
    /// them reads nothing.
    fn closing_paren_end(&mut self, open: usize) -> Option<usize> {
        let recorded = self.unclosed.as_ref().is_some_and(|record| open >= record.from);
        if recorded && self.unclosed.as_ref().is_some_and(|record| record.holds(open)) {
            return None;
        }
        let end = closing_paren_end(self.data, open);
        if end.is_none() && !recorded {
            self.unclosed = Some(UnclosedParens::after(self.data, open));
        }
        end
    }

    pub(super) fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Where the literal string that opens at `data[open]` ends; the same answer as [`literal_string_end`].
    pub(super) fn end(&mut self, open: usize) -> StringEnd {
        self.string_end(open, false)
    }

    /// [`Self::end`]; when `budgeted`, a string that never closes answers `Unclosed` unread once the budget is
    /// spent. The window it reads counts against the budget either way.
    fn string_end(&mut self, open: usize, budgeted: bool) -> StringEnd {
        match self.closing_paren_end(open) {
            Some(end) => StringEnd::Closed(end),
            None if budgeted && self.recovery_budget_spent() => StringEnd::Unclosed,
            None => {
                let (end, scanned) = self.stop_lines.recovery_scan(self.data, open);
                self.recovery_scanned += scanned;
                end
            }
        }
    }

    /// Whether an earlier scan already showed that the array that opens at `suffix`, a tail of the data, never
    /// closes.
    pub(super) fn is_unclosed_array(&self, suffix: &[u8]) -> bool {
        self.unclosed_arrays.contains(&self.offset_of(suffix))
    }

    /// Record the `[` that a scan of `suffix`, a tail of the data, left open, as offsets into `suffix`.
    pub(super) fn record_unclosed_arrays(&mut self, suffix: &[u8], openers: impl IntoIterator<Item = usize>) {
        let offset = self.offset_of(suffix);
        self.unclosed_arrays
            .extend(openers.into_iter().map(|opener| offset + opener));
    }

    /// Whether an earlier search already showed that `suffix`, a tail of the data, holds no `EI` operator.
    pub(super) fn has_no_ei(&self, suffix: &[u8]) -> bool {
        let offset = self.offset_of(suffix);
        self.no_ei_from.is_some_and(|from| offset >= from)
    }

    /// Record that a search of `suffix`, a tail of the data, found no `EI` operator.
    pub(super) fn record_no_ei(&mut self, suffix: &[u8]) {
        let offset = self.offset_of(suffix);
        self.no_ei_from = Some(self.no_ei_from.map_or(offset, |from| from.min(offset)));
    }

    /// The offset of `suffix`, a tail of the data of this stream, from the start of the stream. A scanner that
    /// walks the stream in pieces asks about the objects of a piece by its offsets, so the records of this stream
    /// serve every piece.
    fn offset_of(&self, suffix: &[u8]) -> usize {
        let offset = self.data.len() - suffix.len();
        debug_assert!(
            std::ptr::eq(self.data[offset..].as_ptr(), suffix.as_ptr()),
            "the bytes are not the tail of this stream"
        );
        offset
    }

    /// [`Self::end`] for the `(` at `suffix[open]`, with the answer counted from the start of `suffix`.
    pub(super) fn end_in(&mut self, suffix: &[u8], open: usize) -> StringEnd {
        let base = self.offset_of(suffix);
        shifted_back(self.end(base + open), base)
    }

    /// [`Self::dict_end_as`] for the `<<` at `suffix[open]`, with the answer counted from the start of `suffix`.
    pub(super) fn dict_end_in(&mut self, suffix: &[u8], open: usize, read: BaseRead) -> StringEnd {
        let base = self.offset_of(suffix);
        shifted_back(self.dict_end_as(base + open, read), base)
    }

    /// [`Self::hex_string_end`] for the `<` at `suffix[open]`, with the answer counted from the start of `suffix`.
    pub(super) fn hex_string_end_in(&mut self, suffix: &[u8], open: usize) -> StringEnd {
        let base = self.offset_of(suffix);
        shifted_back(self.hex_string_end(base + open), base)
    }

    /// The index after the first `>` that follows the `<` at `data[open]`, or `None` when the data ends first,
    /// without the stop-line recovery of [`Self::hex_string_end`]. The paths-only scanner skips a hex string by
    /// its raw `>` as it always has, and shares the `>` record so a run of broken hex strings scans once.
    pub(super) fn raw_hex_string_end(&mut self, open: usize) -> Option<usize> {
        self.closing_hex_end(open)
    }

    /// The length to skip after a parse error at `input[0]`, a tail of the data of this stream: to the end of a
    /// recovered string, dictionary or hex string, else one byte.
    pub(super) fn resync_len(&mut self, input: &[u8]) -> usize {
        let end = match input.first() {
            Some(b'(') => self.end_in(input, 0),
            Some(b'<') if input.get(1) == Some(&b'<') => self.dict_end_in(input, 0, BaseRead::Nothing),
            Some(b'<') => self.hex_string_end_in(input, 0),
            _ => return 1,
        };
        match end {
            StringEnd::Recovered(end) => end,
            StringEnd::Closed(_) | StringEnd::Unclosed => 1,
        }
    }
}

/// `end` with its offsets counted from `base` bytes later in the stream.
fn shifted_back(end: StringEnd, base: usize) -> StringEnd {
    match end {
        StringEnd::Closed(end) => StringEnd::Closed(end - base),
        StringEnd::Recovered(end) => StringEnd::Recovered(end - base),
        StringEnd::Unclosed => StringEnd::Unclosed,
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
    recovery_scan(data, open).0
}

/// [`recovery_end`] and the number of bytes its scan read.
fn recovery_scan(data: &[u8], open: usize) -> (StringEnd, usize) {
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
                    return (StringEnd::Recovered(i), i - open);
                }
            }
            _ => i += 1,
        }
    }
    (StringEnd::Unclosed, i - open)
}

/// The stop lines of one stream that follow a line break, for its strings that never close, read once from the
/// first such string on. A walk from the byte after a `(` meets each later escape and line break as a walk from an
/// earlier `(` meets it, since no escape starts at a `(`; so one index answers every string of the stream.
#[derive(Default)]
struct StopLines {
    /// The bytes the index has read, from a byte after a `(` to the end of the last walk.
    read: Option<(usize, usize)>,
    /// The start of each stop line at most `STRING_RECOVERY_LOOKAHEAD` bytes long, and where it ends.
    lines: BTreeMap<usize, usize>,
}

impl StopLines {
    /// [`recovery_scan`] for the string that opens at `data[open]`, from the index. The count of bytes is the one
    /// that scan reads, up to the two bytes of an escape at the end of the window.
    fn recovery_scan(&mut self, data: &[u8], open: usize) -> (StringEnd, usize) {
        let window_end = data.len().min(open + STRING_RECOVERY_LOOKAHEAD + 1);
        self.read_to(data, open + 1, window_end);
        match self.lines.range(open + 1..).next() {
            Some((&start, &end))
                if start - open <= STRING_RECOVERY_LOOKAHEAD
                    && (end < window_end || (end == window_end && window_end == data.len())) =>
            {
                (StringEnd::Recovered(start), start - open)
            }
            _ => (StringEnd::Unclosed, window_end - open),
        }
    }

    /// Read the lines from `from`, the byte after a `(`, to `to` into the index, each byte once.
    fn read_to(&mut self, data: &[u8], from: usize, to: usize) {
        let (start, end) = self.read.unwrap_or((from, from));
        if from < start {
            let landed = index_stop_lines(data, from, start, &mut self.lines);
            debug_assert_eq!(
                landed, start,
                "a walk from a byte after a `(` lands on the byte after the next one"
            );
        }
        let end = if to > end {
            index_stop_lines(data, end, to, &mut self.lines)
        } else {
            end
        };
        self.read = Some((start.min(from), end));
    }
}

/// Walk from `from` to `to` as [`recovery_scan`] walks, and add each stop line after a line break to `lines`. The
/// index where the walk ends, at or just past `to`.
fn index_stop_lines(data: &[u8], from: usize, to: usize, lines: &mut BTreeMap<usize, usize>) -> usize {
    let mut i = from;
    while i < to {
        count_scan_step();
        match data[i] {
            b'\\' if i + 1 < data.len() => i += escape_len(data, i),
            b'\r' | b'\n' => {
                i += if data[i] == b'\r' && data.get(i + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
                if let Some(end) = stop_line_end(data, i) {
                    lines.insert(i, end);
                }
            }
            _ => i += 1,
        }
    }
    i
}

/// Where the line that starts at `data[start]` ends, when it is a stop line of at most `STRING_RECOVERY_LOOKAHEAD`
/// bytes: a longer line cannot lie inside the window of a string before it.
fn stop_line_end(data: &[u8], start: usize) -> Option<usize> {
    let limit = data.len().min(start + STRING_RECOVERY_LOOKAHEAD + 1);
    let found = data[start..limit].iter().position(|&b| b == b'\n' || b == b'\r');
    count_scan_steps(found.map_or(limit - start, |len| len + 1));
    let end = match found {
        Some(len) => start + len,
        None if limit == data.len() => limit,
        None => return None,
    };
    is_stop_line(&data[start..end]).then_some(end)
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

/// Whether the line that starts at `data[start]` ends before `limit`: at a line break, or at the end of the data.
fn line_ends_before(data: &[u8], start: usize, limit: usize) -> bool {
    limit == data.len() || data[start..limit].iter().any(|&b| b == b'\n' || b == b'\r')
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
    /// Bytes the string scans of this module have stepped over on this thread, and one step for each question
    /// about a dictionary; tests bound the work of a scanner.
    pub(super) static SCAN_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn count_scan_step() {
    #[cfg(test)]
    SCAN_STEPS.with(|steps| steps.set(steps.get() + 1));
}

/// [`SCAN_STEPS`] for a scan that knows how many bytes it read.
pub(super) fn count_scan_steps(count: usize) {
    #[cfg(test)]
    SCAN_STEPS.with(|steps| steps.set(steps.get() + count));
    #[cfg(not(test))]
    let _ = count;
}

/// Where the dictionary that opens with `<<` at `data[open]` ends, as [`StringEnds::dict_end`] answers; for a
/// test that keeps no [`StringEnds`] for its stream.
#[cfg(test)]
pub(super) fn dict_end(data: &[u8], open: usize) -> StringEnd {
    StringEnds::new(data).dict_end(open)
}

/// Where the hex string that opens with `<` at `data[open]` ends, as [`StringEnds::hex_string_end`] answers; for a
/// test that keeps no [`StringEnds`] for its stream.
#[cfg(test)]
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

/// How the walk from an opener that never closes ends.
enum Walk {
    /// At the start of a stop line that lies wholly inside the window of the opener.
    StopLine(usize),
    /// At the `(` of the first string that never closes, inside the window, with no stop line before it.
    Paren(usize),
    /// At a stop line that ends past the window, at a line past the window too long to judge, or at the end of the
    /// window.
    Nothing,
    /// At the end of the scan budget, inside the window.
    OutOfBudget,
}

/// What a call site of a dictionary end read before this module; the budget never refuses that read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BaseRead {
    /// No dictionary: every read is budgeted, and a refused read answers `Unclosed`.
    Nothing,
    /// The dictionary to its `>>`.
    ToClose,
    /// The dictionary to its `>>`, and the stop line of its first string that never closes.
    ToCloseAndString,
}

enum DictScan {
    Closed(usize),
    /// The dictionary reaches the end of the data unclosed, and so does every `<<` of `openers`, the ones still
    /// open at the end of the scan: the scan from a `<<` reads each token after it the same way whatever came
    /// before, so a later question about one of them needs no scan to the end of the data. `string` is the
    /// first string of the scan that never closes, which ends each of them at its stop line.
    Open {
        openers: Vec<usize>,
        string: Option<usize>,
    },
    /// The scan used up the budget of the stream before it found an end.
    OutOfBudget,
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
mod tests;
