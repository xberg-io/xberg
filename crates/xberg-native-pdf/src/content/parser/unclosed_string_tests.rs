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
    assert_eq!(skip_bracket_array_scan(data, 0), at(data, "3 4 m"));
}

#[test]
fn bracket_scan_reads_a_comment_as_white_space() {
    for comment in ["% ]", "% ("] {
        let data = format!("[ 3 {comment}\n 2 ] 0 d");
        let data = data.as_bytes();
        assert_eq!(skip_bracket_array_scan(data, 0), at(data, "2 ]") + 3, "{comment:?}");
    }
}

#[test]
fn dictionary_skip_ends_at_a_recovered_string() {
    let data = b"<< /K (broken >>\n3 4 m\n";
    assert_eq!(skip_dict_raw(data, 0), Some(at(data, "3 4 m")));
}

#[test]
fn dictionary_skip_reads_a_comment_as_white_space() {
    let data = b"<< /K 1 % >>\n /S 2 >> BDC";
    assert_eq!(skip_dict_raw(data, 0), Some(at(data, "2 >>") + 4));
    let data = b"<< /K 1 % (\n /S 2 >> BDC";
    assert_eq!(skip_dict_raw(data, 0), Some(at(data, "2 >>") + 4));
}

#[test]
fn et_search_skips_a_recovered_string() {
    let data = b"(broken Tj\nET\nrest";
    assert_eq!(skip_literal_string_for_et_scan(data, 0), at(data, "ET"));
    assert_eq!(scan_to_et(data).map(<[u8]>::len), Some(5));
}

#[test]
fn et_search_keeps_a_closed_string() {
    let data = b"(a (b) c) ET";
    assert_eq!(skip_literal_string_for_et_scan(data, 0), at(data, " ET"));
    assert_eq!(scan_to_et(b"(a) Tj ET rest").map(<[u8]>::len), Some(5));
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
    let states = forward_scan_ctm(data, &[at(data, "BT")]).expect("the scan runs");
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
    replay_deferred_operators(STRAY_BEFORE_CM, &STRAY_BEFORE_CM[at(STRAY_BEFORE_CM, "BT")..], &mut ops);
    assert_eq!(scale_of_each_cm(&ops), vec![1.0]);
}

#[test]
fn replay_with_a_handler_resumes_after_a_recovered_string() {
    let mut ops = Vec::new();
    let mut count = 0;
    replay_deferred_operators_with(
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
