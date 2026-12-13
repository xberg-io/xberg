//! Each scanner of `parser.rs` on an unclosed literal string and on a `%` comment inside an array or dictionary.
//!
//! The string rule itself is tested in `content/skip.rs`; these tests pin that every scanner calls it.

use super::*;

fn at(data: &[u8], needle: &str) -> usize {
    data.windows(needle.len())
        .position(|w| w == needle.as_bytes())
        .unwrap_or_else(|| panic!("{needle:?} not in the data"))
}

#[test]
fn raw_string_skip_ends_at_the_stop_line() {
    let data = b"(broken words\n3 4 m\n(x) Tj\n";
    assert_eq!(literal_string_end(data, 0), StringEnd::Recovered(at(data, "3 4 m")));
}

#[test]
fn raw_string_skip_keeps_a_closed_string_and_an_unclosed_string_without_stop_line() {
    let data = b"(ab (c) d\\) e) tail";
    assert_eq!(literal_string_end(data, 0), StringEnd::Closed(at(data, " tail")));
    assert_eq!(literal_string_end(b"(broken words\nplain\n", 0), StringEnd::Unclosed);
}

#[test]
fn array_skip_ends_at_a_recovered_string() {
    let data = b"[ (broken ]\n3 4 m\n";
    assert_eq!(array_end(data, 0), StringEnd::Recovered(at(data, "3 4 m")));
}

#[test]
fn array_skip_reads_a_comment_as_white_space() {
    for comment in ["% ]", "% ("] {
        let data = format!("[ 3 {comment}\n 2 ] 0 d");
        let data = data.as_bytes();
        assert_eq!(
            array_end(data, 0),
            StringEnd::Closed(at(data, "2 ]") + 3),
            "{comment:?}"
        );
    }
}

#[test]
fn bracket_scan_ends_at_a_recovered_string() {
    let data = b"[ (broken ]\n3 4 m\n";
    assert_eq!(
        skip_bracket_array_scan(data, 0),
        StringEnd::Recovered(at(data, "3 4 m"))
    );
}

#[test]
fn bracket_scan_reads_a_comment_as_white_space() {
    for comment in ["% ]", "% ("] {
        let data = format!("[ 3 {comment}\n 2 ] 0 d");
        let data = data.as_bytes();
        assert_eq!(
            skip_bracket_array_scan(data, 0),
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
fn the_text_parser_scans_each_byte_a_bounded_number_of_times_after_many_recoveries_between_text_objects() {
    // The strings lie in the graphics before the text object, where the graphics scan reads them. ~keep
    let broken = text_object_of_broken_strings(2000);
    let mut data = broken[3..broken.len() - 3].to_vec();
    data.extend_from_slice(b"Q\nBT (x) Tj ET\n");
    let per_byte = scan_steps_per_byte(&data, |data| {
        parse_and_execute_text_only(data, |_| Ok(())).expect("the stream parses");
    });
    assert!((1..=4).contains(&per_byte), "{per_byte} string scan steps per byte");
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
fn the_text_parser_resumes_after_an_unclosed_string() {
    let ops = text_only_ops(b"(broken words\n1 0 0 1 5 6 cm\nBT\n(x) Tj\nET\n");
    assert_eq!(scale_of_each_cm(&ops), vec![1.0]);
    assert!(
        ops.iter()
            .any(|op| matches!(op, Operator::Cm { e, f, .. } if *e == 5.0 && *f == 6.0))
    );
}

#[test]
fn the_text_parser_sees_a_restore_after_an_unclosed_string() {
    let ops = text_only_ops(b"(broken words\n0 0 m\nQ\n");
    assert!(ops.contains(&Operator::RestoreState), "{ops:?}");
}

#[test]
fn the_text_parser_ignores_a_restore_inside_an_unclosed_string() {
    let ops = text_only_ops(b"(broken Q words\n0 0 m\n");
    assert!(!ops.contains(&Operator::RestoreState), "{ops:?}");
}

fn text_only_ops(data: &[u8]) -> Vec<Operator> {
    let mut ops = Vec::new();
    parse_and_execute_text_only(data, |op| {
        ops.push(op);
        Ok(())
    })
    .expect("the stream parses");
    ops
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
    replay_deferred_operators(STRAY_BEFORE_CM, &STRAY_BEFORE_CM[at(STRAY_BEFORE_CM, "BT")..], &mut ops);
    assert_eq!(scale_of_each_cm(&ops), vec![1.0]);
}

#[test]
fn replay_with_a_handler_resumes_after_a_recovered_string() {
    let mut ops = Vec::new();
    replay_deferred_operators_with(STRAY_BEFORE_CM, &STRAY_BEFORE_CM[at(STRAY_BEFORE_CM, "BT")..], |op| {
        ops.push(op);
        Ok(())
    })
    .expect("the replay runs");
    assert_eq!(scale_of_each_cm(&ops), vec![1.0]);
}

#[test]
fn a_large_stream_resumes_after_a_recovered_string_before_a_deferred_cm() {
    // The stray string lies in the graphics before the first text object of a stream above 256 KiB. ~keep
    let mut data = b"0 0 m\n".repeat(50_000);
    data.extend_from_slice(STRAY_BEFORE_CM);
    data.extend_from_slice(b" /F1 12 Tf (x) Tj ET Q\n");
    assert!(data.len() > CAP_COUNTS_EVERY_OPERATOR_UP_TO_BYTES);
    assert_eq!(scale_of_each_cm(&text_only_ops(&data)), vec![1.0]);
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
    text_only_ops(data)
        .into_iter()
        .take_while(|op| !matches!(op, Operator::BeginText))
        .filter(|op| matches!(op, Operator::SetFillColor { .. } | Operator::SetFillColorN { .. }))
        .last()
}

#[test]
fn the_text_parser_drops_the_operands_before_a_recovered_colour_setter() {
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
fn the_text_parser_keeps_the_operands_before_a_closed_string_of_a_quote_operator() {
    let ops = text_only_ops(b"0.1 0.2 (shown) \"\nBT\n(x) Tj\nET\n");
    let spacing = ops.iter().find_map(|op| match op {
        Operator::DoubleQuote {
            word_space, char_space, ..
        } => Some((*word_space, *char_space)),
        _ => None,
    });
    assert_eq!(spacing, Some((0.1, 0.2)), "{ops:?}");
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
