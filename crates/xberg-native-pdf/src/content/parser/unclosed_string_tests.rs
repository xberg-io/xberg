//! Each scanner of `parser.rs` on an unclosed literal string, dictionary or hex string, and on a `%` comment inside
//! an array or dictionary.
//!
//! The string rule itself is tested in `content/skip.rs`; these tests pin that every scanner calls it. They also
//! pin the rule for a dictionary and a hex string, which reuses the stop line of the string rule.

use super::*;

mod dict_walk_tests;
mod scan_bound_tests;

fn resync_len(data: &[u8]) -> usize {
    StringEnds::new(data).resync_len(data)
}

fn at(data: &[u8], needle: &str) -> usize {
    data.windows(needle.len())
        .position(|w| w == needle.as_bytes())
        .unwrap_or_else(|| panic!("{needle:?} not in the data"))
}

#[test]
fn raw_string_skip_ends_at_the_stop_line() {
    let data = b"(broken words\n3 4 m\n(x) Tj\n";
    assert_eq!(skip_literal_string_raw(data, 0), Some(at(data, "3 4 m")));
}

#[test]
fn raw_string_skip_keeps_a_closed_string_and_an_unclosed_string_without_stop_line() {
    let data = b"(ab (c) d\\) e) tail";
    assert_eq!(skip_literal_string_raw(data, 0), Some(at(data, " tail")));
    assert_eq!(skip_literal_string_raw(b"(broken words\nplain\n", 0), None);
}

#[test]
fn array_skip_ends_at_a_recovered_string() {
    let data = b"[ (broken ]\n3 4 m\n";
    assert_eq!(skip_array_raw(data, 0), Some(at(data, "3 4 m")));
}

#[test]
fn array_skip_reads_a_comment_as_white_space() {
    for comment in ["% ]", "% ("] {
        let data = format!("[ 3 {comment}\n 2 ] 0 d");
        let data = data.as_bytes();
        assert_eq!(skip_array_raw(data, 0), Some(at(data, "2 ]") + 3), "{comment:?}");
    }
}

#[test]
fn bracket_scan_ends_at_a_recovered_string() {
    let data = b"[ (broken ]\n3 4 m\n";
    assert_eq!(
        skip_bracket_array_scan(&mut StringEnds::new(data), 0),
        StringEnd::Recovered(at(data, "3 4 m"))
    );
}

#[test]
fn bracket_scan_reads_a_comment_as_white_space() {
    for comment in ["% ]", "% ("] {
        let data = format!("[ 3 {comment}\n 2 ] 0 d");
        let data = data.as_bytes();
        assert_eq!(
            skip_bracket_array_scan(&mut StringEnds::new(data), 0),
            StringEnd::Closed(at(data, "2 ]") + 3),
            "{comment:?}"
        );
    }
}

#[test]
fn dictionary_skip_ends_at_a_recovered_string() {
    let data = b"<< /K (broken >>\n3 4 m\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "3 4 m")));
}

#[test]
fn dictionary_skip_reads_a_comment_as_white_space() {
    let data = b"<< /K 1 % >>\n /S 2 >> BDC";
    assert_eq!(dict_end(data, 0), StringEnd::Closed(at(data, "2 >>") + 4));
    let data = b"<< /K 1 % (\n /S 2 >> BDC";
    assert_eq!(dict_end(data, 0), StringEnd::Closed(at(data, "2 >>") + 4));
}

#[test]
fn et_search_skips_a_recovered_string() {
    let data = b"(broken Tj\nET\nrest";
    assert_eq!(
        skip_literal_string_for_et_scan(&mut StringEnds::new(data), 0),
        at(data, "ET")
    );
    assert_eq!(rest_after_et(data), Some(5));
}

#[test]
fn et_search_keeps_a_closed_string() {
    let data = b"(a (b) c) ET";
    assert_eq!(
        skip_literal_string_for_et_scan(&mut StringEnds::new(data), 0),
        at(data, " ET")
    );
    assert_eq!(rest_after_et(b"(a) Tj ET rest"), Some(5));
}

fn rest_after_et(data: &[u8]) -> Option<usize> {
    scan_to_et(&mut StringEnds::new(data), 0).map(<[u8]>::len)
}

/// `BT`, then `reps` strings that never close, each followed by a path line, then `ET`.
fn text_object_of_broken_strings(reps: usize) -> Vec<u8> {
    let mut data = b"BT\n".to_vec();
    data.extend(std::iter::repeat_n(*b"(x\n0 0 m\n", reps).flatten());
    data.extend_from_slice(b"ET\n");
    data
}

/// The bytes the string scans step over while `scan` runs, per byte of `data`.
fn scan_steps_per_byte(data: &[u8], scan: impl FnOnce(&[u8])) -> usize {
    crate::content::skip::SCAN_STEPS.with(|steps| steps.set(0));
    scan(data);
    crate::content::skip::SCAN_STEPS.with(std::cell::Cell::get) / data.len()
}

#[test]
fn et_search_scans_each_byte_a_bounded_number_of_times_after_many_recoveries() {
    // Each string recovers at its path line and the search resumes there. A new scan to the end of the data for
    // each string would step over about `reps / 2` bytes per byte.
    let data = text_object_of_broken_strings(2000);
    let rest = rest_after_et(&data);
    assert_eq!(rest, Some(1), "the search reaches the ET");
    let per_byte = scan_steps_per_byte(&data, |data| {
        rest_after_et(data);
    });
    assert!((1..=4).contains(&per_byte), "{per_byte} string scan steps per byte");
}

#[test]
fn images_and_paths_scan_each_byte_a_bounded_number_of_times_across_text_objects() {
    // One broken string in each of many text objects: the stream keeps one record of the strings for all of them.
    let mut data = Vec::new();
    for _ in 0..2000 {
        data.extend_from_slice(b"BT\n(x\n0 0 m\nET\n");
    }
    data.extend_from_slice(b"/Im0 Do\n");
    let per_byte = scan_steps_per_byte(&data, |data| {
        let ops = parse_content_stream_images_only(data).expect("images parse");
        assert!(
            ops.iter().any(|op| matches!(op, Operator::Do { .. })),
            "the image after the text objects"
        );
    });
    assert!(
        (1..=4).contains(&per_byte),
        "images: {per_byte} string scan steps per byte"
    );
    let per_byte = scan_steps_per_byte(&data, |data| {
        parse_content_stream_paths_only(data).expect("paths parse");
    });
    assert!(
        (1..=4).contains(&per_byte),
        "paths: {per_byte} string scan steps per byte"
    );
}

#[test]
fn ctm_scan_and_restore_check_scan_each_byte_a_bounded_number_of_times() {
    let mut data = text_object_of_broken_strings(2000);
    data.extend_from_slice(b"Q\n");
    // The text position is the last byte, so the scan reads every string before it. ~keep
    let per_byte = scan_steps_per_byte(&data, |data| {
        forward_scan_ctm(data, &[data.len() - 1], &mut |_| false).expect("the scan runs");
    });
    assert!(
        (1..=4).contains(&per_byte),
        "ctm scan: {per_byte} string scan steps per byte"
    );
    let per_byte = scan_steps_per_byte(&data, |data| {
        assert!(has_unbalanced_restore(data, 0, data.len()), "the Q after the strings");
    });
    assert!(
        (1..=4).contains(&per_byte),
        "restore check: {per_byte} string scan steps per byte"
    );
}

#[test]
fn tj_array_reads_a_comment_as_white_space() {
    for comment in ["% ]", "% ("] {
        let data = format!("[ (a) {comment}\n (b) ]");
        let parsed = parse_tj_array_fast(data.as_bytes(), 0).map(|(elements, end)| (elements.len(), end));
        assert_eq!(parsed, Some((2, data.len())), "{comment:?}");
    }
}

#[test]
fn tj_array_with_a_closed_string_is_unchanged() {
    let data = b"[ (a) 5 (b) ] TJ";
    let parsed = parse_tj_array_fast(data, 0).map(|(elements, end)| (elements.len(), end));
    assert_eq!(parsed, Some((3, at(data, "]") + 1)));
}

#[test]
fn fast_string_parse_still_refuses_an_unclosed_string() {
    assert!(parse_literal_string_fast(b"(broken\n3 4 m\n", 0).is_none());
    assert_eq!(
        parse_literal_string_fast(b"(ab) x", 0).map(|(bytes, end)| (bytes.len(), end)),
        Some((2, 4))
    );
}

#[test]
fn tj_array_with_an_unclosed_string_is_left_to_the_resync() {
    assert!(parse_tj_array_fast(b"[ (a) (broken ]\n", 0).is_none());
}

#[test]
fn ctm_forward_scan_resumes_after_an_unclosed_string() {
    let data = b"(broken words\n1 0 0 1 5 6 cm\nBT\n(x) Tj\nET\n";
    let states = forward_scan_ctm(data, &[at(data, "BT")], &mut |_| false).expect("the scan runs");
    assert_eq!(states[0].ctm, (1.0, 0.0, 0.0, 1.0, 5.0, 6.0));
}

#[test]
fn restore_check_sees_a_restore_after_an_unclosed_string() {
    let data = b"(broken words\n0 0 m\nQ\n";
    assert!(has_unbalanced_restore(data, 0, data.len()));
}

#[test]
fn restore_check_ignores_a_restore_inside_an_unclosed_string() {
    let data = b"(broken Q words\n0 0 m\n";
    assert!(!has_unbalanced_restore(data, 0, data.len()));
}

/// A stray `(` whose unclosed string holds a `cm` that must not run, then the real `cm` on the next line.
const STRAY_BEFORE_CM: &[u8] = b"q (stray 2 0 0 2 0 0 cm words\n1 0 0 1 5 6 cm\nBT";

fn scale_of_each_cm(ops: &[Operator]) -> Vec<f32> {
    ops.iter()
        .filter_map(|op| match op {
            Operator::Cm { a, .. } => Some(*a),
            _ => None,
        })
        .collect()
}

#[test]
fn replay_resumes_after_a_recovered_string() {
    let mut ops = Vec::new();
    replay_deferred_operators(
        &mut StringEnds::new(STRAY_BEFORE_CM),
        STRAY_BEFORE_CM,
        &STRAY_BEFORE_CM[at(STRAY_BEFORE_CM, "BT")..],
        &mut ops,
    );
    assert_eq!(scale_of_each_cm(&ops), vec![1.0]);
}

#[test]
fn replay_with_a_handler_resumes_after_a_recovered_string() {
    let mut ops = Vec::new();
    let mut count = 0;
    replay_deferred_operators_with(
        &mut StringEnds::new(STRAY_BEFORE_CM),
        STRAY_BEFORE_CM,
        &STRAY_BEFORE_CM[at(STRAY_BEFORE_CM, "BT")..],
        &mut count,
        |op| {
            ops.push(op);
            Ok(())
        },
    )
    .expect("the replay runs");
    assert_eq!(scale_of_each_cm(&ops), vec![1.0]);
}

#[test]
fn replay_with_a_tracker_resumes_after_a_recovered_string() {
    let mut ops = Vec::new();
    let mut count = 0;
    let mut handler = |op: Operator| {
        ops.push(op);
        Ok(())
    };
    replay_deferred_operators_tracked(
        &mut StringEnds::new(STRAY_BEFORE_CM),
        STRAY_BEFORE_CM,
        &STRAY_BEFORE_CM[at(STRAY_BEFORE_CM, "BT")..],
        &mut count,
        &mut handler,
        &mut |op, handler| handler(op),
    )
    .expect("the replay runs");
    assert_eq!(scale_of_each_cm(&ops), vec![1.0]);
}

#[test]
#[allow(deprecated)]
fn text_only_parser_resumes_after_a_recovered_string() {
    let data = b"q (stray 2 0 0 2 0 0 cm words\n1 0 0 1 5 6 cm\nBT /F1 12 Tf (shown) Tj ET Q\n";
    let ops = parse_content_stream_text_only(data).expect("the stream parses");
    assert_eq!(scale_of_each_cm(&ops), vec![1.0]);
}

#[test]
#[allow(deprecated)]
fn text_only_parser_resumes_after_a_recovered_string_inside_a_text_block() {
    let data = b"BT /F1 12 Tf (stray 2 0 0 2 0 0 cm words\n1 0 0 1 5 6 cm\n(shown) Tj ET\n";
    let ops = parse_content_stream_text_only(data).expect("the stream parses");
    assert_eq!(scale_of_each_cm(&ops), vec![1.0]);
}

fn fill_at_bt(data: &[u8]) -> Option<Operator> {
    let mut states = forward_scan_ctm(data, &[at(data, "BT")], &mut |_| false).expect("the scan runs");
    states.remove(0).fill_op
}

#[test]
fn ctm_forward_scan_drops_the_operands_before_a_recovered_string() {
    let fill = fill_at_bt(b"0.2 (broken\n0.5 sc\nBT\n(x) Tj\nET\n");
    assert_eq!(fill, Some(Operator::SetFillColor { components: vec![0.5] }));
    let fill = fill_at_bt(b"0.2 /P1 (broken\n0.5 scn\nBT\n(x) Tj\nET\n");
    assert_eq!(
        fill,
        Some(Operator::SetFillColorN {
            components: vec![0.5],
            name: None
        })
    );
}

#[test]
fn ctm_forward_scan_keeps_the_operands_before_a_closed_string() {
    let data = b"0.1 0.2 (shown) \"\nBT\n(x) Tj\nET\n";
    let states = forward_scan_ctm(data, &[at(data, "BT")], &mut |_| false).expect("the scan runs");
    assert_eq!((states[0].text.word_spacing, states[0].text.char_spacing), (0.1, 0.2));
}

#[test]
#[allow(deprecated)]
fn text_only_parser_drops_the_operands_before_a_recovered_string() {
    let ops =
        parse_content_stream_text_only(b"0.2 (broken\n0.5 sc\nBT /F1 10 Tf (A) Tj ET\n").expect("the stream parses");
    assert!(
        ops.contains(&Operator::SetFillColor { components: vec![0.5] }),
        "{ops:?}"
    );
}

#[test]
#[allow(deprecated)]
fn text_only_parser_keeps_the_operands_before_a_closed_string() {
    let ops =
        parse_content_stream_text_only(b"0.1 0.2 (shown) \"\nBT /F1 10 Tf (A) Tj ET\n").expect("the stream parses");
    let spacing = ops.iter().find_map(|op| match op {
        Operator::DoubleQuote {
            word_space, char_space, ..
        } => Some((*word_space, *char_space)),
        _ => None,
    });
    assert_eq!(spacing, Some((0.1, 0.2)), "{ops:?}");
}

#[test]
fn paths_parser_skips_an_unclosed_hex_string_to_its_raw_gt() {
    // The paths scanner skips a `<` to the next `>` byte and, when there is none, resumes one byte later, so the
    // path operator on the same line is still emitted even though a later stop line ends the recovered hex string.
    let ops = parse_content_stream_paths_only(b"<4142 0 0 m\nBT\n").expect("the stream parses");
    assert!(ops.iter().any(|op| matches!(op, Operator::MoveTo { .. })), "{ops:?}");
}

#[test]
fn paths_parser_drops_the_operands_before_a_recovered_string() {
    let ops = parse_content_stream_paths_only(b"1 (broken\n[3 1] 0 d\n0 0 m\n").expect("the stream parses");
    assert!(
        ops.contains(&Operator::SetDash {
            array: vec![3.0, 1.0],
            phase: 0.0
        }),
        "{ops:?}"
    );
}

#[test]
#[allow(deprecated)]
fn text_only_parser_drops_the_operands_before_an_array_or_dictionary_ended_by_a_recovered_string() {
    for opening in ["[", "<< /K"] {
        let data = format!("0.2 {opening} (broken\n0.5 sc\nBT /F1 10 Tf (A) Tj ET\n");
        let ops = parse_content_stream_text_only(data.as_bytes()).expect("the stream parses");
        assert!(
            ops.contains(&Operator::SetFillColor { components: vec![0.5] }),
            "{opening}: {ops:?}"
        );
    }
}

#[test]
fn paths_parser_drops_the_operands_before_an_array_ended_by_a_recovered_string() {
    let ops = parse_content_stream_paths_only(b"1 [ (broken\n[3 1] 0 d\n0 0 m\n").expect("the stream parses");
    assert!(
        ops.contains(&Operator::SetDash {
            array: vec![3.0, 1.0],
            phase: 0.0
        }),
        "{ops:?}"
    );
}

#[test]
fn array_and_dictionary_ends_tell_a_recovered_string_from_a_closed_one() {
    let data = b"[ (broken ]\n3 4 m\n";
    assert_eq!(array_end(data, 0), StringEnd::Recovered(at(data, "3 4 m")));
    assert_eq!(array_end(b"[ (a) 1 ] x", 0), StringEnd::Closed(9));
    let data = b"<< /K (broken >>\n3 4 m\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "3 4 m")));
    assert_eq!(dict_end(b"<< /K (a) >> x", 0), StringEnd::Closed(12));
}

/// The stream of each test below: a colour setter whose operand and operator sit on two lines after a stray `(`.
/// No line before the `BT` line is a stop line, so the stray string ends at `BT` and drops the setter.
const SPLIT_COLOUR: &[u8] = b"0.2 (broken\n0.5\nsc\nBT /F1 10 Tf (A) Tj ET\n";

#[test]
fn full_parser_ends_a_recovered_string_only_at_a_stop_line_that_holds_its_operands() {
    let ops = parse_content_stream(SPLIT_COLOUR).expect("the stream parses");
    assert!(matches!(ops.first(), Some(Operator::BeginText)), "{ops:?}");
    assert!(
        !ops.iter().any(|op| matches!(op, Operator::SetFillColor { .. })),
        "{ops:?}"
    );
}

#[test]
#[allow(deprecated)]
fn text_only_parser_ends_a_recovered_string_only_at_a_stop_line_that_holds_its_operands() {
    let ops = parse_content_stream_text_only(SPLIT_COLOUR).expect("the stream parses");
    assert!(matches!(ops.first(), Some(Operator::BeginText)), "{ops:?}");
    assert!(
        !ops.iter().any(|op| matches!(op, Operator::SetFillColor { .. })),
        "{ops:?}"
    );
}

#[test]
fn text_executor_ends_a_recovered_string_only_at_a_stop_line_that_holds_its_operands() {
    let mut ops = Vec::new();
    parse_and_execute_text_only(SPLIT_COLOUR, |op| {
        ops.push(op);
        Ok(())
    })
    .expect("the stream parses");
    assert!(matches!(ops.first(), Some(Operator::BeginText)), "{ops:?}");
    assert!(
        !ops.iter().any(|op| matches!(op, Operator::SetFillColor { .. })),
        "{ops:?}"
    );
}

#[test]
fn ctm_forward_scan_ends_a_recovered_string_only_at_a_stop_line_that_holds_its_operands() {
    let data = b"0.2 (broken\n0.5\nsc\nBT\n(x) Tj\nET\n";
    assert_eq!(fill_at_bt(data), None);
}

#[test]
fn paths_parser_ends_a_recovered_string_only_at_a_stop_line_that_holds_its_operands() {
    let ops = parse_content_stream_paths_only(b"1 (broken\n[3 1]\n0\nd\n0 0 m\n").expect("the stream parses");
    assert!(!ops.iter().any(|op| matches!(op, Operator::SetDash { .. })), "{ops:?}");
    assert!(ops.iter().any(|op| matches!(op, Operator::MoveTo { .. })), "{ops:?}");
}

// ── A dictionary or hex string that never closes ends at a stop line, as a string does ──────────────────────

/// `opener`, a line break, filler lines that are no stop lines, then `stop` and a closing line, so that `stop`
/// starts `gap` bytes after the start of `opener`.
fn stop_line_at(opener: &str, gap: usize, stop: &str) -> Vec<u8> {
    let mut data = format!("{opener}\n").into_bytes();
    while gap - data.len() > 60 {
        data.extend_from_slice(&[b'x'; 59]);
        data.push(b'\n');
    }
    match gap - data.len() {
        0 => {}
        1 => data.push(b'\n'),
        rest => {
            data.extend(std::iter::repeat_n(b'y', rest - 1));
            data.push(b'\n');
        }
    }
    assert_eq!(data.len(), gap);
    data.extend_from_slice(stop.as_bytes());
    data.extend_from_slice(b"0.6 g\n");
    data
}

#[test]
fn dictionary_without_a_string_ends_at_the_stop_line() {
    let data = b"<< /K 1\n0.5 sc\nBT\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "0.5 sc")));
    let data = b"<< /K << /L 1 >>\r\n0.5 sc\r\nBT\r\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "0.5 sc")));
}

#[test]
fn hex_string_without_a_close_ends_at_the_stop_line() {
    let data = b"<4142\n0.5 sc\nBT\n";
    assert_eq!(hex_string_end(data, 0), StringEnd::Recovered(at(data, "0.5 sc")));
}

#[test]
fn dictionary_and_hex_string_that_close_are_never_cut() {
    let data = b"<< /K 1\n0.5 sc\n(x) Tj\n>> BDC";
    assert_eq!(dict_end(data, 0), StringEnd::Closed(data.len() - " BDC".len()));
    let data = b"<4142\n0.5 sc\n<4344>\n";
    assert_eq!(hex_string_end(data, 0), StringEnd::Closed(data.len() - 1));
}

#[test]
fn dictionary_reads_a_closed_string_and_a_comment_as_one_token() {
    // The `>>` and the stop line inside the string end nothing; the dictionary has no `>>` of its own.
    let data = b"<< /K (a >>\n0.5 sc\n) /L 1\n0.6 g\nBT\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "0.6 g")));
    let data = b"<< /K 1 % >> (\n0.5 sc\nBT\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "0.5 sc")));
    let data = b"<< /K <41\n0.5 sc\n42> /L 1\n0.6 g\nBT\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "0.6 g")));
}

#[test]
fn dictionary_with_an_unclosed_string_ends_at_the_first_stop_line() {
    // A stop line before the string ends the dictionary there: the lines between the `<<` and the `(` are not the
    // string's.
    let data = b"<< /K 1\n0.5 sc\n(broken\n0.6 g\nBT\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "0.5 sc")));
    // A string that comes before any stop line ends the dictionary at its own stop line.
    let data = b"<< /K (broken\n0.5 sc\nBT\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "0.5 sc")));
    // The line that holds the `(` is no stop line, so the string decides and the lines it holds are its own.
    let data = b"<< /K 1\n/K (broken\nword\n0.6 g\nBT\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "0.6 g")));
    // A `(` that comes before any stop line hands the dictionary to the string, which reads a backslash before a
    // line break as part of the string: the next line does not start there.
    let data = b"<< /K (broken\\\n0.5 sc\n0.6 g\nBT\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "0.6 g")));
    // The window of that line is counted from the `(`: it may start up to 32,767 bytes after the `(`.
    let inside = stop_line_at("<< /K (broken", 32_767, "0.5 sc\n");
    assert_eq!(dict_end(&inside, 0), StringEnd::Recovered(32_767));
    let crossing = stop_line_at("<< /K (broken", 32_768, "0.5 sc\n");
    assert_eq!(dict_end(&crossing, 0), StringEnd::Unclosed);
    // A first stop line that crosses the window of the `<<` gives the dictionary no end, also when a string that
    // never closes follows it.
    let straddling = stop_line_at("<< /K 1", 32_762, "0.5 sc\n(broken\n");
    assert_eq!(dict_end(&straddling, 0), StringEnd::Unclosed);
}

/// `<< /K 1`, `lines` text lines, then a `(` that never closes and a colour line, then one more text line.
fn dictionary_then_text_lines_then_a_stray_string(lines: usize) -> Vec<u8> {
    let mut data = b"<< /K 1\n".to_vec();
    for n in 0..lines {
        data.extend_from_slice(format!("BT /F1 10 Tf (word{n}) Tj ET\n").as_bytes());
    }
    data.extend_from_slice(b"(broken\n0.5 sc\nBT /F1 10 Tf (A) Tj ET\n");
    data
}

/// The strings that `Tj` shows, in stream order.
fn shown_strings(ops: &[Operator]) -> Vec<String> {
    ops.iter()
        .filter_map(|op| match op {
            Operator::Tj { text } => Some(String::from_utf8_lossy(text).into_owned()),
            _ => None,
        })
        .collect()
}

/// Every text entry reads the stream, and each shows the strings of `want`.
#[allow(deprecated)]
fn assert_every_text_entry_shows(data: &[u8], want: &[String]) {
    let full = parse_content_stream(data).expect("the stream parses");
    assert_eq!(shown_strings(&full), want, "full parser");
    let text_only = parse_content_stream_text_only(data).expect("the stream parses");
    assert_eq!(shown_strings(&text_only), want, "text-only parser");
    let mut executed = Vec::new();
    parse_and_execute_text_only(data, |op| {
        executed.push(op);
        Ok(())
    })
    .expect("the stream parses");
    assert_eq!(shown_strings(&executed), want, "text executor");
}

fn words(lines: usize) -> Vec<String> {
    (0..lines)
        .map(|n| format!("word{n}"))
        .chain(std::iter::once("A".to_string()))
        .collect()
}

#[test]
fn text_lines_between_an_unclosed_dictionary_and_a_stray_string_are_kept() {
    // The dictionary ends at its first stop line, so the three text lines show; the stray string ends at the
    // colour line after it and drops nothing more.
    let data = dictionary_then_text_lines_then_a_stray_string(3);
    assert_every_text_entry_shows(&data, &words(3));
}

#[test]
fn text_lines_farther_from_an_unclosed_dictionary_than_the_window_are_kept() {
    // The first stop line is next to the `<<`; the `(` lies more than 32,767 bytes after it.
    let data = dictionary_then_text_lines_then_a_stray_string(1_500);
    assert!(data.len() > 40_000, "{} bytes", data.len());
    assert_every_text_entry_shows(&data, &words(1_500));
}

#[test]
fn dictionary_and_hex_string_need_a_stop_line_wholly_inside_the_window() {
    for opener in ["<< /K 1", "<4142"] {
        let inside = stop_line_at(opener, 32_761, "0.5 sc\n");
        let end = if opener.starts_with("<<") {
            dict_end(&inside, 0)
        } else {
            hex_string_end(&inside, 0)
        };
        assert_eq!(
            end,
            StringEnd::Recovered(32_761),
            "{opener}: the line ends inside the window"
        );
        let crossing = stop_line_at(opener, 32_762, "0.5 sc\n");
        let end = if opener.starts_with("<<") {
            dict_end(&crossing, 0)
        } else {
            hex_string_end(&crossing, 0)
        };
        assert_eq!(end, StringEnd::Unclosed, "{opener}: the line ends past the window");
        // The line starts at the first byte past the window, where its slice of the window is empty.
        let at_the_edge = stop_line_at(opener, 32_768, "0.5 sc\n");
        let end = if opener.starts_with("<<") {
            dict_end(&at_the_edge, 0)
        } else {
            hex_string_end(&at_the_edge, 0)
        };
        assert_eq!(end, StringEnd::Unclosed, "{opener}: the line starts at the window end");
        let beyond = stop_line_at(opener, 33_000, "0.5 sc\n");
        let end = if opener.starts_with("<<") {
            dict_end(&beyond, 0)
        } else {
            hex_string_end(&beyond, 0)
        };
        assert_eq!(end, StringEnd::Unclosed, "{opener}: the line starts past the window");
    }
}

#[test]
fn dictionary_and_hex_string_with_no_stop_line_keep_the_old_handling() {
    assert_eq!(dict_end(b"<< /K 1\nsome words\n", 0), StringEnd::Unclosed);
    assert_eq!(hex_string_end(b"<4142\nsome words\n", 0), StringEnd::Unclosed);
}

#[test]
fn resync_skips_to_the_stop_line_of_a_dictionary_or_hex_string() {
    let data = b"<< /K 1\n0.5 sc\n";
    assert_eq!(resync_len(data), at(data, "0.5 sc"));
    let data = b"<4142\n0.5 sc\n";
    assert_eq!(resync_len(data), at(data, "0.5 sc"));
    assert_eq!(resync_len(b"<< /K 1 >> x\n0.5 sc\n"), 1);
    assert_eq!(resync_len(b"<4142> x\n0.5 sc\n"), 1);
    assert_eq!(resync_len(b"<< /K 1\nsome words\n"), 1);
}

/// `prefix` and the opener, one stop line, then the text that shows the colour. Only the opener changes.
fn fill_after(opener: &str, setter: &str) -> Option<Operator> {
    fill_at_bt(format!("{opener}\n{setter}\nBT\n(x) Tj\nET\n").as_bytes())
}

fn sc_half() -> Option<Operator> {
    Some(Operator::SetFillColor { components: vec![0.5] })
}

#[test]
fn ctm_forward_scan_ends_a_dictionary_or_hex_string_at_the_stop_line() {
    for opener in [
        "0.2 << /K (broken",
        "0.2 << /K 1",
        "0.2 << /K << /L (broken",
        "0.2 <4142",
    ] {
        assert_eq!(fill_after(opener, "0.5 sc"), sc_half(), "{opener}");
    }
    assert_eq!(
        fill_after("/P1 << /K 1", "0.5 scn"),
        Some(Operator::SetFillColorN {
            components: vec![0.5],
            name: None
        })
    );
    assert_eq!(
        fill_after("0.2 <4142", "0.5 g"),
        Some(Operator::SetFillGray { gray: 0.5 })
    );
}

#[test]
fn ctm_forward_scan_takes_the_matrix_from_the_stop_line_of_a_dictionary_or_hex_string() {
    for opener in ["1 0 << /K (broken", "1 0 << /K 1", "1 0 <4142"] {
        let data = format!("{opener}\n1 0 0 1 5 6 cm\nBT\n(x) Tj\nET\n");
        let states =
            forward_scan_ctm(data.as_bytes(), &[at(data.as_bytes(), "BT")], &mut |_| false).expect("the scan runs");
        assert_eq!(states[0].ctm, (1.0, 0.0, 0.0, 1.0, 5.0, 6.0), "{opener}");
    }
}

#[test]
fn ctm_forward_scan_keeps_a_dictionary_or_hex_string_that_closes() {
    // The closed string holds a `>>` and a colour setter; neither ends the dictionary or sets the fill.
    assert_eq!(fill_after("/Span << /K (a >> 0.9 g) >> BDC", "0.5 sc"), sc_half());
    let data = b"/Span << /K (a >> 0.9 g) >> BDC\nBT\n(x) Tj\nET\n";
    let states = forward_scan_ctm(data, &[at(data, "BT")], &mut |_| false).expect("the scan runs");
    assert_eq!(states[0].fill_op, None);
    // A later `>>` closes a dictionary while the recovery budget lasts: the stop line inside it is no colour setter.
    let data = b"<< /K 1\n0.5 sc\n>> BDC\nBT\n(x) Tj\nET\n";
    let states = forward_scan_ctm(data, &[at(data, "BT")], &mut |_| false).expect("the scan runs");
    assert_eq!(states[0].fill_op, None);
    let data = b"<4142\n0.5 sc\n<4344>\nBT\n(x) Tj\nET\n";
    let states = forward_scan_ctm(data, &[at(data, "BT")], &mut |_| false).expect("the scan runs");
    assert_eq!(states[0].fill_op, None);
}

#[test]
fn ctm_forward_scan_without_a_stop_line_in_the_window_skips_the_rest() {
    let data = stop_line_at("0.2 << /K 1", 33_000, "0.5 sc\nBT\n(x) Tj\nET\n");
    let states = forward_scan_ctm(&data, &[at(&data, "BT")], &mut |_| false).expect("the scan runs");
    assert_eq!(states[0].fill_op, None);
}

fn fill_colour_ops(ops: &[Operator]) -> Vec<Vec<f32>> {
    ops.iter()
        .filter_map(|op| match op {
            Operator::SetFillColor { components } => Some(components.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn full_parser_drops_the_operands_inside_a_dictionary_or_hex_string_that_never_closes() {
    for opener in ["0.2 << /K 1", "0.2 <4142", "0.2 << /K (broken"] {
        let data = format!("{opener}\n0.5 sc\nBT /F1 10 Tf (A) Tj ET\n");
        let ops = parse_content_stream(data.as_bytes()).expect("the stream parses");
        assert_eq!(fill_colour_ops(&ops), vec![vec![0.5]], "{opener}: {ops:?}");
    }
}

#[test]
#[allow(deprecated)]
fn text_parsers_keep_the_colour_after_a_dictionary_or_hex_string_that_never_closes() {
    for opener in ["0.2 << /K 1", "0.2 <4142", "0.2 << /K (broken"] {
        let data = format!("{opener}\n0.5 sc\nBT /F1 10 Tf (A) Tj ET\n");
        let ops = parse_content_stream_text_only(data.as_bytes()).expect("the stream parses");
        assert_eq!(fill_colour_ops(&ops), vec![vec![0.5]], "text only, {opener}: {ops:?}");
        let mut ops = Vec::new();
        parse_and_execute_text_only(data.as_bytes(), |op| {
            ops.push(op);
            Ok(())
        })
        .expect("the stream parses");
        assert_eq!(
            fill_colour_ops(&ops),
            vec![vec![0.5]],
            "text execute, {opener}: {ops:?}"
        );
    }
}

#[test]
fn et_search_ends_a_dictionary_or_hex_string_at_the_stop_line() {
    assert_eq!(rest_after_et(b"BT\n<< /K 1\n0 0 m\nET\nrest"), Some(5));
    assert_eq!(rest_after_et(b"BT\n<4142\n0 0 m\nET\nrest"), Some(5));
    // A dictionary that closes is read as before, and an ET in a hex string that closes is no end of text.
    assert_eq!(rest_after_et(b"BT\n<< /K 1 >> BDC\nET\nrest"), Some(5));
    assert_eq!(rest_after_et(b"BT\n<4142 ET> Tj\nET\nrest"), Some(5));
}

#[test]
fn et_search_scans_each_byte_a_bounded_number_of_times_after_many_dictionary_and_hex_recoveries() {
    for opener in ["<< /K 1", "<4142"] {
        let mut data = b"BT\n".to_vec();
        data.extend(std::iter::repeat_n(format!("{opener}\n0 0 m\n").into_bytes(), 2000).flatten());
        data.extend_from_slice(b"ET\n");
        assert_eq!(rest_after_et(&data), Some(1), "{opener}: the search reaches the ET");
        let per_byte = scan_steps_per_byte(&data, |data| {
            rest_after_et(data);
        });
        assert!((1..=4).contains(&per_byte), "{opener}: {per_byte} scan steps per byte");
    }
}

#[test]
fn ctm_scan_reads_each_byte_a_bounded_number_of_times_after_many_dictionary_and_hex_recoveries() {
    for opener in ["<< /K 1", "<4142"] {
        let mut data = b"BT\n".to_vec();
        data.extend(std::iter::repeat_n(format!("{opener}\n0 0 m\n").into_bytes(), 2000).flatten());
        data.extend_from_slice(b"ET\nQ\n");
        let per_byte = scan_steps_per_byte(&data, |data| {
            forward_scan_ctm(data, &[data.len() - 1], &mut |_| false).expect("the scan runs");
        });
        assert!((1..=4).contains(&per_byte), "{opener}: {per_byte} scan steps per byte");
    }
}

#[test]
fn et_search_takes_the_stop_line_of_a_dictionary_not_the_hex_string_in_it() {
    // The `>` after the stop line would close a hex string that starts at the second `<`; the dictionary has none.
    assert_eq!(rest_after_et(b"BT\n<< /K 1\n0 0 m\nET\nrest >\n"), Some(8));
}

#[test]
fn et_search_takes_the_rest_of_the_data_for_a_hex_string_with_no_end() {
    // No `>` and no stop line follow the `<`, so the `ET` after it is part of the hex string.
    assert_eq!(rest_after_et(b"BT\n<4142 ET\n"), None);
}

#[test]
fn ctm_forward_scan_drops_the_operands_before_a_closed_dictionary_and_keeps_those_before_a_hex_string() {
    assert_eq!(fill_after("0.5 << /K 1 >> sc", "0 0 m"), None);
    assert_eq!(fill_after("0.5 <4142> sc", "0 0 m"), sc_half());
}

#[test]
fn dictionary_and_hex_string_end_a_line_break_that_straddles_the_window_edge_as_unclosed() {
    for opener in ["<< /K 1", "<4142"] {
        // The `\r` is the last byte of the window, so the line that starts after its `\n` lies outside it.
        let mut data = opener.as_bytes().to_vec();
        data.resize(32_767, b' ');
        data.extend_from_slice(b"\r\n0.5 sc\n");
        let end = if opener.starts_with("<<") {
            dict_end(&data, 0)
        } else {
            hex_string_end(&data, 0)
        };
        assert_eq!(end, StringEnd::Unclosed, "{opener}");
    }
}

#[test]
fn dictionary_recovery_reads_a_comment_as_one_token() {
    // The `(` in the comment opens no string, so the line after it is still the stop line.
    let data = b"<< /K 1 % (\n0.5 sc\n) x\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "0.5 sc")));
}

#[test]
fn dictionary_recovery_reads_a_nested_opener_as_a_dictionary_not_a_hex_string() {
    // A hex string that starts at the second `<` would end at the `>` after the stop line and hide it.
    let data = b"<< /K << /L 1\n0.5 sc\nx >\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "0.5 sc")));
}

#[test]
fn dictionary_scan_reads_a_hex_string_whole_so_a_paren_in_it_opens_no_string() {
    let data = b"<< /K <(> >> x";
    assert_eq!(dict_end(data, 0), StringEnd::Closed(at(data, " x")));
}

/// A stream of `reps` copies of `piece` that has no stop line, and then a stop line and a text object, each
/// farther from every opener than the recovery window.
fn hostile_stream(piece: &[u8], reps: usize) -> Vec<u8> {
    let mut data = piece.repeat(reps);
    data.extend_from_slice(b"\n0.5 sc\nBT\n(x) Tj\nET\nQ\n");
    data
}

/// Run `scan` on `data` and require a bounded number of string scan steps for each byte, and a run time far below
/// the minutes that a stream of this size took when each opener read the rest of the data again. The step count is
/// the bound of the scans in this module. The time limit is loose because the object parser reads the rest of the
/// data for each `(` that never closes, and a debug build under load needs seconds for that. ~keep
fn assert_scan_is_bounded(label: &str, data: &[u8], scan: impl FnOnce(&[u8])) {
    let started = std::time::Instant::now();
    let per_byte = scan_steps_per_byte(data, scan);
    let elapsed = started.elapsed();
    assert!(per_byte <= 16, "{label}: {per_byte} scan steps per byte");
    assert!(elapsed < std::time::Duration::from_secs(30), "{label}: {elapsed:?}");
}

#[allow(deprecated)]
#[test]
fn every_scanner_reads_a_hostile_stream_of_unclosed_openers_in_bounded_time() {
    // 60,000 bytes, so the window of 32,767 bytes covers about half of the stream from its first opener.
    for piece in [&b"<<("[..], b"<(", b"<<", b"<", b"<<(<", b"<< /K (", b"<< /K } "] {
        let reps = 60_000 / piece.len();
        let data = hostile_stream(piece, reps);
        let name = String::from_utf8_lossy(piece).into_owned();
        let mut text = b"BT\n".to_vec();
        text.extend_from_slice(&data);
        assert_scan_is_bounded(&format!("{name} et search"), &text, |data| {
            rest_after_et(data);
        });
        assert_scan_is_bounded(&format!("{name} ctm scan"), &data, |data| {
            forward_scan_ctm(data, &[data.len() - 1], &mut |_| false);
        });
        assert_scan_is_bounded(&format!("{name} restore check"), &data, |data| {
            has_unbalanced_restore(data, 0, data.len());
        });
        assert_scan_is_bounded(&format!("{name} full parser"), &data, |data| {
            let _ = parse_content_stream(data);
        });
        assert_scan_is_bounded(&format!("{name} text only parser"), &data, |data| {
            let _ = parse_content_stream_text_only(data);
        });
        assert_scan_is_bounded(&format!("{name} text executor"), &data, |data| {
            let _ = parse_and_execute_text_only(data, |_| Ok(()));
        });
        assert_scan_is_bounded(&format!("{name} paths parser"), &data, |data| {
            let _ = parse_content_stream_paths_only(data);
        });
        assert_scan_is_bounded(&format!("{name} images parser"), &data, |data| {
            let _ = parse_content_stream_images_only(data);
        });
    }
}

#[test]
fn graphics_region_scan_reads_a_double_angle_bracket_as_a_dictionary_not_a_hex_string() {
    // The `>` ends no dictionary, so the dictionary ends at the stop line. Read as a hex string, it would end at the
    // `>` and keep the operand of the line before it.
    let data = b"0.2 << /K 1 >\n0.5 sc\nBT";
    let mut errors = 0usize;
    match scan_graphics_region(&mut StringEnds::new(data), data, &mut errors) {
        ScanResult::NeedFullParse { operand_start, .. } => assert_eq!(operand_start, b"0.5 sc\nBT"),
        _ => panic!("the scan stops at the colour operator"),
    }
}

#[test]
fn et_search_reads_a_closed_dictionary_by_its_second_angle_bracket_as_a_hex_string() {
    // The dictionary closes, so the search moves on by one byte and reads the second `<` as a hex string; the `>`
    // after `/A` ends that hex string, and the `ET` after it ends the text, as before.
    let data = b"BT\n<< /A > ET >> Tj\nET\nrest";
    assert_eq!(rest_after_et(data), Some(data.len() - at(data, " >> Tj")));
}

#[test]
fn a_dictionary_with_a_hex_string_that_never_closes_ends_at_the_first_stop_line() {
    // No `>` is left, so the hex string never closes. The string that never closes after the stop line must not
    // end the dictionary at its own stop line.
    let data = b"<< /K <4142\n0.5 sc\n(x\n0.6 g\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "0.5 sc")));
}

/// Twenty-four dictionaries that never close, 36,000 bytes of comment lines, `tail`, then one text object: the scan
/// budget of the stream is spent before `tail`.
fn spent_then(tail: &[u8]) -> Vec<u8> {
    let mut data = b"<<>\n".repeat(24);
    data.extend([&b"%"[..], &[b'x'; 58], b"\n"].concat().repeat(600));
    data.extend_from_slice(tail);
    data.extend_from_slice(b"1 0 0 1 50 60 cm\nBT\n/F1 10 Tf\n(hello) Tj\nET\nEMC\n");
    data
}

/// The operators of the full parser, the text-only parser and the text executor.
#[allow(deprecated)]
fn ops_of_every_text_pass(data: &[u8]) -> [Vec<Operator>; 3] {
    let mut executed = Vec::new();
    parse_and_execute_text_only(data, |op| {
        executed.push(op);
        Ok(())
    })
    .expect("the stream executes");
    [
        parse_content_stream(data).expect("the stream parses"),
        parse_content_stream_text_only(data).expect("the stream parses"),
        executed,
    ]
}

#[test]
fn every_text_pass_skips_a_closing_dictionary_whole_after_the_budget_is_spent() {
    // The string value holds a `>`, so a scanner that reads the second `<` as a hex string ends it there and reads
    // the lines inside the string as operators. ~keep
    let data = spent_then(b"/Span << /A (a > b\nBT\n/F1 10 Tf\n(ghost) Tj\nET\n) >> BDC\n");
    let shown = ops_of_every_text_pass(&data).map(|ops| shown_strings(&ops));
    let hello = vec!["hello".to_string()];
    assert_eq!(shown, [hello.clone(), hello.clone(), hello]);
}

#[test]
fn a_dictionary_whose_string_never_closes_ends_at_its_stop_line_after_the_budget_is_spent() {
    // The `(` comes before any stop line of the dictionary, so the string ends it at `0.5 sc`, as before this
    // change; the show line inside the string is dropped and the fill is set. ~keep
    let data = spent_then(b"/Span << /K 1 (broken (ghost) Tj\n0.5 sc\n");
    let fill = Operator::SetFillColor { components: vec![0.5] };
    for (pass, ops) in ["full", "text-only", "text executor"]
        .iter()
        .zip(ops_of_every_text_pass(&data))
    {
        assert_eq!(shown_strings(&ops), ["hello"], "{pass}");
        assert!(ops.contains(&fill), "{pass}: no fill in {ops:?}");
    }
}
