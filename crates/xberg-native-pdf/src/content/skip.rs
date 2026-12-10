//! String and comment rules that every content stream scanner shares: where a literal string ends, even when it
//! never closes, and where a `%` comment ends. Strict audit parsing and the object lexer do not use this module;
//! they refuse an unclosed string.

use super::parser::{fixed_arity, is_whitespace, is_whitespace_or_delimiter};

/// How far from its `(` a stop line may lie and still end an unclosed string: the PDF 1.7 limit for a string
/// (Annex C). A stop line farther away leaves the string unclosed.
const STRING_RECOVERY_LOOKAHEAD: usize = 32_767;

/// Where the literal string that opens at `data[open]` ends.
///
/// `Closed(end)`: the matching `)`; `end` is the index after it. `Recovered(end)`: the string never closes and
/// ends at `end`, the start of the first later line that holds a content operator with its own operands; the
/// bytes between the `(` and `end` are dropped. `Unclosed`: no matching `)` and no such line within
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
    let mut i = open + 1;
    let mut depth: u32 = 1;
    let mut stop: Option<usize> = None;
    while i < data.len() {
        match data[i] {
            // An escape takes the next byte; a backslash before a line break escapes the whole break, so
            // the next line does not start here. ~keep
            b'\\' if i + 1 < data.len() => {
                i += if data[i + 1] == b'\r' && data.get(i + 2) == Some(&b'\n') {
                    3
                } else {
                    2
                };
            }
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
                if stop.is_none() && i - open <= STRING_RECOVERY_LOOKAHEAD && is_stop_line(&data[i..]) {
                    stop = Some(i);
                }
            }
            _ => i += 1,
        }
    }
    stop.map_or(StringEnd::Unclosed, StringEnd::Recovered)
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

/// The length to skip after a parse error at `input[0]`: to the end of a recovered string, else one byte.
pub(super) fn resync_len(input: &[u8]) -> usize {
    if input.first() == Some(&b'(')
        && let StringEnd::Recovered(end) = literal_string_end(input, 0)
    {
        return end;
    }
    1
}

/// One operand on a stop line: the index after it, and whether it holds a string that a show operator reads.
struct Operand {
    end: usize,
    shown: bool,
}

/// Whether the line at the start of `rest` is a content operator with its own operands: operands (numbers,
/// names, arrays, dictionaries, hex strings) and then an operator keyword whose operand count matches, or a
/// string or array of strings followed by a text-showing operator.
///
/// A line that opens a string it does not close, or holds a word that is not an operator, is not a stop line.
fn is_stop_line(rest: &[u8]) -> bool {
    let end = rest
        .iter()
        .position(|&b| b == b'\n' || b == b'\r')
        .unwrap_or(rest.len());
    let line = &rest[..end];
    let mut i = 0;
    let mut operands = 0usize;
    let mut shown = false;
    loop {
        while i < line.len() && is_whitespace(line[i]) {
            i += 1;
        }
        let Some(&b) = line.get(i) else {
            return false;
        };
        if b.is_ascii_alphabetic() || b == b'\'' || b == b'"' {
            let start = i;
            while i < line.len() && (line[i].is_ascii_alphanumeric() || matches!(line[i], b'*' | b'\'' | b'"')) {
                i += 1;
            }
            return is_stop_operator(&line[start..i], operands, shown);
        }
        let Some(operand) = scan_operand(line, i) else {
            return false;
        };
        i = operand.end;
        operands += 1;
        shown |= operand.shown;
    }
}

/// Read the operand that starts at `line[i]`; `None` if no operand starts there or it does not close on the line.
fn scan_operand(line: &[u8], i: usize) -> Option<Operand> {
    match line[i] {
        b'(' => match literal_string_end(line, i) {
            StringEnd::Closed(end) => Some(Operand { end, shown: true }),
            _ => None,
        },
        b'[' => scan_array(line, i),
        b'<' if line.get(i + 1) == Some(&b'<') => line[i + 2..].windows(2).position(|w| w == b">>").map(|p| Operand {
            end: i + p + 4,
            shown: false,
        }),
        b'<' => line[i..].iter().position(|&b| b == b'>').map(|p| Operand {
            end: i + p + 1,
            shown: false,
        }),
        b'/' | b'0'..=b'9' | b'+' | b'-' | b'.' => {
            let mut end = i + 1;
            while end < line.len() && !is_whitespace_or_delimiter(line[end]) {
                end += 1;
            }
            Some(Operand { end, shown: false })
        }
        _ => None,
    }
}

/// Read the array that opens at `line[i]`. A string in it must close inside the array.
fn scan_array(line: &[u8], i: usize) -> Option<Operand> {
    let mut j = i + 1;
    let mut shown = false;
    while j < line.len() && line[j] != b']' {
        if line[j] == b'(' {
            match literal_string_end(line, j) {
                StringEnd::Closed(end) => {
                    j = end;
                    shown = true;
                    continue;
                }
                _ => return None,
            }
        }
        j += 1;
    }
    (j < line.len()).then_some(Operand { end: j + 1, shown })
}

/// Whether `op`, with `operands` operands before it, is a content operator that ends an unclosed string.
///
/// `shown` is true when one of the operands is a string. The operand counts come from `fixed_arity`; the
/// operators with no operand and the ones with a variable count are listed here.
fn is_stop_operator(op: &[u8], operands: usize, shown: bool) -> bool {
    match op {
        b"Tj" | b"TJ" | b"'" | b"\"" => shown,
        b"q" | b"Q" | b"h" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" | b"W" | b"W*"
        | b"BT" | b"ET" | b"T*" | b"EMC" | b"BI" | b"BX" | b"EX" => operands == 0,
        b"Do" => operands == 1,
        b"sc" | b"SC" | b"scn" | b"SCN" => operands >= 1,
        _ => std::str::from_utf8(op)
            .ok()
            .and_then(fixed_arity)
            .is_some_and(|arity| arity == operands),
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
        let mut data = b"(".to_vec();
        data.extend(std::iter::repeat_n(b'x', STRING_RECOVERY_LOOKAHEAD - 2));
        data.push(b'\n');
        assert_eq!(data.len(), STRING_RECOVERY_LOOKAHEAD);
        data.extend_from_slice(b"3 4 m\n");
        assert_eq!(
            literal_string_end(&data, 0),
            StringEnd::Recovered(STRING_RECOVERY_LOOKAHEAD)
        );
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
        data.extend(std::iter::repeat_n(b'x', STRING_RECOVERY_LOOKAHEAD - 2));
        data.push(b'\n');
        let start = data.len();
        data.extend_from_slice(b"3 4 m\n");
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
