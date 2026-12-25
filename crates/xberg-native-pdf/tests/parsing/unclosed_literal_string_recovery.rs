//! A literal string that never closes ends at the next line that holds a complete content operator with the operands
//! it takes, so the text, paths and images after a stray `(` are kept. A string that closes is never cut. Strict
//! parsing refuses the stream.

use crate::common;

use xberg_native_pdf::content::parser::visit_complete_content_stream;
use xberg_native_pdf::content::{
    Operator, parse_and_execute_text_only, parse_content_stream, parse_content_stream_images_only,
    parse_content_stream_paths_only,
};

const HELLO: &str = "Hello recovered text";
const SECOND: &str = "Second line here";
const TEXT_OBJECT: &str = "BT /F1 12 Tf 100 200 Td (Hello recovered text) Tj ET\n";
const LARGE_PADDING: usize = 300_000;

/// Path operators on their own lines, at least `bytes` bytes of them.
fn path_padding(bytes: usize) -> (String, usize) {
    let line = "0 0 m 1 1 l S\n";
    let lines = bytes.div_ceil(line.len());
    (line.repeat(lines), lines)
}

fn shown(ops: &[Operator]) -> String {
    ops.iter()
        .filter_map(|op| match op {
            Operator::Tj { text } => Some(String::from_utf8_lossy(text).into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("|")
}

fn count(ops: &[Operator], is: impl Fn(&Operator) -> bool) -> usize {
    ops.iter().filter(|op| is(op)).count()
}

fn move_tos(ops: &[Operator]) -> usize {
    count(ops, |op| matches!(op, Operator::MoveTo { .. }))
}

fn executed_text(data: &[u8]) -> String {
    let mut ops = Vec::new();
    parse_and_execute_text_only(data, |op| {
        ops.push(op);
        Ok(())
    })
    .expect("the text-only executor never errors on a damaged stream");
    shown(&ops)
}

fn stream_with_stray_parens(parens: usize, padding: usize) -> (String, usize) {
    let (pad, lines) = path_padding(padding);
    (format!("{}\n{pad}{TEXT_OBJECT}", "(".repeat(parens)), lines)
}

#[test]
fn stray_parens_before_path_padding_keep_the_text_in_every_text_entry() {
    for parens in [1, 1500] {
        for padding in [0, LARGE_PADDING] {
            let (stream, _) = stream_with_stray_parens(parens, padding);
            let data = stream.as_bytes();
            assert_eq!(
                executed_text(data),
                HELLO,
                "text-only executor: {parens} parens, {padding} bytes of paths"
            );
            let full = parse_content_stream(data).expect("full parse");
            assert_eq!(
                shown(&full),
                HELLO,
                "full parser: {parens} parens, {padding} bytes of paths"
            );
        }
    }
}

#[test]
fn stray_parens_keep_every_path_before_the_text() {
    for padding in [0, LARGE_PADDING] {
        let (stream, lines) = stream_with_stray_parens(1500, padding);
        let data = stream.as_bytes();
        assert_eq!(move_tos(&parse_content_stream(data).expect("full parse")), lines);
        assert_eq!(
            move_tos(&parse_content_stream_paths_only(data).expect("paths parse")),
            lines
        );
    }
}

#[test]
fn strict_parsing_refuses_a_stream_with_an_unclosed_string() {
    let (stream, _) = stream_with_stray_parens(1500, 0);
    assert!(visit_complete_content_stream(stream.as_bytes(), usize::MAX, |_| true).is_err());
}

#[test]
fn unclosed_string_inside_a_text_object_keeps_the_next_text_line() {
    let stream = format!("BT /F1 12 Tf 100 200 Td (broken text Tj\n0 -14 Td ({SECOND}) Tj ET\n");
    assert_eq!(executed_text(stream.as_bytes()), SECOND);
}

#[test]
fn unclosed_string_in_a_text_object_keeps_the_image_and_paths_after_the_text_object_ends() {
    let stream = "BT /F1 12 Tf 100 200 Td (broken Tj\nET\nq 1 0 0 1 0 0 cm /Im0 Do Q\n3 4 m 5 6 l S\n";
    let images = parse_content_stream_images_only(stream.as_bytes()).expect("images parse");
    let names: Vec<_> = images
        .iter()
        .filter_map(|op| match op {
            Operator::Do { name } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(names, ["Im0"]);
    let paths = parse_content_stream_paths_only(stream.as_bytes()).expect("paths parse");
    assert_eq!(move_tos(&paths), 1);
}

#[test]
fn paths_only_parser_keeps_the_path_after_a_stray_paren() {
    let stream = format!("(\nq 1 0 0 1 10 10 cm 3 4 m 5 6 l S Q\n{TEXT_OBJECT}");
    let paths = parse_content_stream_paths_only(stream.as_bytes()).expect("paths parse");
    assert_eq!(move_tos(&paths), 1);
    assert_eq!(executed_text(stream.as_bytes()), HELLO);
}

#[test]
fn large_stream_keeps_the_text_after_a_stray_paren_in_a_text_region() {
    let (pad, _) = path_padding(LARGE_PADDING);
    let stream = format!("q\n{pad}BT /F1 12 Tf 100 200 Td (broken Tj\n0 -14 Td ({SECOND}) Tj ET\nQ\n");
    assert_eq!(executed_text(stream.as_bytes()), SECOND);
}

#[test]
fn large_stream_keeps_the_text_after_a_stray_paren_between_regions() {
    let (pad, _) = path_padding(LARGE_PADDING);
    let stream = format!("BT (A) Tj ET\n(\n{pad}q 1 0 0 1 5 5 cm {TEXT_OBJECT}Q\n");
    assert_eq!(executed_text(stream.as_bytes()), format!("A|{HELLO}"));
}

#[test]
fn a_hex_string_shown_on_the_next_line_stops_an_unclosed_string() {
    let stream = format!("BT /F1 12 Tf 100 200 Td (broken\n<4142> Tj\n0 0 m\n({SECOND}) Tj ET\n");
    assert_eq!(executed_text(stream.as_bytes()), format!("AB|{SECOND}"));
}

#[test]
fn a_bracket_in_a_comment_does_not_make_a_stop_line() {
    // The `]` and the `TJ` on the first line after the `(` are in a comment, so that line shows nothing and the
    // string ends at the path line.
    let stream = format!("BT /F1 12 Tf 100 200 Td (broken\n[(junk) % ] TJ\nTj\n0 0 m\n({SECOND}) Tj ET\n");
    assert_eq!(executed_text(stream.as_bytes()), SECOND);
}

#[test]
fn a_show_line_with_the_wrong_operands_does_not_make_a_stop_line() {
    for line in ["(junk) 1 2 Tj", "(junk) \"", "1 (junk) Tj"] {
        let stream = format!("BT /F1 12 Tf 100 200 Td (broken\n{line}\n0 0 m\n({SECOND}) Tj ET\n");
        assert_eq!(executed_text(stream.as_bytes()), SECOND, "{line:?}");
    }
}

#[test]
fn string_that_closes_is_never_cut_by_lines_that_look_like_operators() {
    let stream = "BT /F1 12 Tf 100 200 Td (line one\nBT\n0 0 m\nq\nline two) Tj\n0 -14 Td (second) Tj ET\n";
    let ops = parse_content_stream(stream.as_bytes()).expect("full parse");
    assert_eq!(shown(&ops), "line one\nBT\n0 0 m\nq\nline two|second");
    assert_eq!(move_tos(&ops), 0);
}

#[test]
fn string_that_closes_after_more_than_the_cap_is_never_cut() {
    let stream = format!(
        "BT /F1 12 Tf 100 200 Td ({}\nBT\n{}) Tj ET\nBT /F1 12 Tf 100 100 Td (after long) Tj ET\n",
        "x".repeat(40_000),
        "y".repeat(10)
    );
    let ops = parse_content_stream(stream.as_bytes()).expect("full parse");
    let texts = shown(&ops);
    assert!(
        texts.ends_with("|after long"),
        "{}",
        &texts[texts.len().saturating_sub(40)..]
    );
    assert_eq!(texts.matches('|').count(), 1);
}

#[test]
fn nested_escaped_and_percent_strings_are_unchanged() {
    let stream = "BT /F1 12 Tf 100 200 Td (a (nested (deep)) end) Tj (esc \\) paren \\( open) Tj (50 % off ) Tj ET\n";
    let ops = parse_content_stream(stream.as_bytes()).expect("full parse");
    assert_eq!(shown(&ops), "a (nested (deep)) end|esc ) paren ( open|50 % off ");
}

#[test]
fn parens_in_a_comment_open_and_close_nothing() {
    let stream = format!("% a comment with an open ( paren\n{TEXT_OBJECT}% and a close ) paren\n");
    assert_eq!(executed_text(stream.as_bytes()), HELLO);
}

#[test]
fn unclosed_string_with_no_stop_line_in_reach_keeps_the_text_that_follows() {
    // No line after the `(` holds a complete operator for more than 32767 bytes, so the string
    // stays unclosed and the parse error skips one byte at a time, as before the recovery rule existed.
    let filler = "plain words only here\n".repeat(1600);
    let stream = format!("(\n{filler}{TEXT_OBJECT}");
    assert_eq!(executed_text(stream.as_bytes()), HELLO);
    assert!(visit_complete_content_stream(stream.as_bytes(), usize::MAX, |_| true).is_err());
}

#[test]
fn many_stray_parens_on_one_line_are_not_recovered() {
    // Known gap: with no line break after the `(` there is no stop line, so the rule changes nothing and the
    // text is lost as before. This test pins that result; it is not a goal.
    let stream = format!("{} 0 0 m 1 1 l S {TEXT_OBJECT}", "(".repeat(1500)).replace('\n', " ");
    assert_eq!(executed_text(stream.as_bytes()), "");
}

#[test]
fn page_text_survives_a_stray_paren_through_the_whole_document_path() {
    for parens in [1, 1500] {
        for padding in [0, LARGE_PADDING] {
            let (stream, _) = stream_with_stray_parens(parens, padding);
            let content = stream.replace("/F1", "/Helvetica");
            let text = common::build_and_extract_page0(&content);
            assert!(
                text.contains(HELLO),
                "{parens} parens, {padding} bytes of paths: got {text:?}"
            );
        }
    }
}
