//! The walk from a dictionary that never closes, when its first stop line, a stray `(` and the end of the
//! 32,767-byte window lie in different orders: every text entry keeps the complete text lines.

use super::*;

/// A line of names and numbers only: it holds no operator, so it is never a stop line.
const JUNK_LINE: &str = "/Name 12 /Other 7\n";

/// A stray string, the colour line after it, then one more text line.
const STRAY_TAIL: &str = "(broken\n0.5 sc\nBT /F1 10 Tf (A) Tj ET\n";

/// A text line that holds the stray string, the colour line after it, then one more text line.
const TEXT_LINE_WITH_STRAY: &str = "BT /F1 10 Tf (word0) Tj ET (broken\n0.5 sc\nBT /F1 10 Tf (A) Tj ET\n";

fn text_lines(lines: usize) -> String {
    (0..lines).map(|n| format!("BT /F1 10 Tf (word{n}) Tj ET\n")).collect()
}

/// `<< /K 1`, filler lines that are no stop lines, then `rest`, which starts `pos` bytes after the `<<`.
fn dictionary_then_at(pos: usize, rest: &str) -> Vec<u8> {
    let mut data = stop_line_at("<< /K 1", pos, rest);
    data.truncate(data.len() - "0.6 g\n".len());
    data
}

/// More than 256 KiB of path operators before `tail`, so that the text executor takes its prescan route.
fn after_path_padding(tail: &[u8]) -> Vec<u8> {
    let mut data: Vec<u8> = (0..14_000)
        .flat_map(|i| format!("{}.0 {}.0 m {}.0 {}.0 l n\n", i % 500, (i * 7) % 500, i % 97, i % 89).into_bytes())
        .collect();
    assert!(data.len() > 256 * 1024, "{} bytes", data.len());
    data.extend_from_slice(tail);
    data
}

/// Every text entry shows the strings of `want`, on `data` and on `data` behind the path padding.
fn assert_small_and_large_show(data: &[u8], want: &[String]) {
    assert_every_text_entry_shows(data, want);
    assert_every_text_entry_shows(&after_path_padding(data), want);
}

#[test]
fn text_lines_before_a_stray_string_are_kept_when_the_first_stop_line_is_past_the_window() {
    let junk_lines = JUNK_LINE.repeat(1_900);
    let junk_line = format!("{}\n", "/N 1 ".repeat(6_800));
    for (form, junk, lines) in [
        ("many junk lines", &junk_lines, 3),
        ("one junk line", &junk_line, 3),
        ("many text lines", &junk_lines, 1_500),
    ] {
        assert!(junk.len() > 33_000, "{form}: {} bytes", junk.len());
        let data = format!("<< /K 1\n{junk}{}{STRAY_TAIL}", text_lines(lines)).into_bytes();
        assert_eq!(dict_end(&data, 0), StringEnd::Unclosed, "{form}");
        assert_small_and_large_show(&data, &words(lines));
    }
    // The first text line starts at the first byte past the window.
    let data = dictionary_then_at(32_768, &format!("{}{STRAY_TAIL}", text_lines(3)));
    assert_eq!(dict_end(&data, 0), StringEnd::Unclosed, "edge");
    assert_small_and_large_show(&data, &words(3));
}

#[test]
fn text_lines_before_a_stray_string_are_kept_when_the_first_stop_line_crosses_the_window_end() {
    let data = dictionary_then_at(32_757, &format!("{}{STRAY_TAIL}", text_lines(3)));
    assert_eq!(dict_end(&data, 0), StringEnd::Unclosed);
    assert_small_and_large_show(&data, &words(3));
}

#[test]
fn a_stop_line_that_holds_the_stray_string_and_crosses_the_window_end_keeps_its_text() {
    // The `(` lies inside the window, but the line that holds it is the first stop line and ends past the window.
    let data = dictionary_then_at(32_737, TEXT_LINE_WITH_STRAY);
    assert!(at(&data, "(broken") < 32_768);
    assert_eq!(dict_end(&data, 0), StringEnd::Unclosed);
    assert_small_and_large_show(&data, &["word0".to_string(), "A".to_string()]);
}

#[test]
fn a_line_with_the_stray_string_too_long_to_judge_leaves_the_dictionary_unclosed() {
    // The `(` lies inside the window, but its line runs on for more than the lookahead from its own start, so the
    // walk cannot judge it and drops nothing; the full parser keeps the text before the `(`.
    let line = format!(
        "BT /F1 10 Tf (word0) Tj ET {}(broken {}0.5 sc",
        "0 ".repeat(15_990),
        "0 ".repeat(500)
    );
    assert!(line.len() > 32_768, "{} bytes", line.len());
    let data = format!("<< /K 1\n{line}\n0.6 g\nBT /F1 10 Tf (A) Tj ET\n").into_bytes();
    assert!(at(&data, "(broken") < 32_768);
    assert_eq!(dict_end(&data, 0), StringEnd::Unclosed);
    let full = parse_content_stream(&data).expect("the stream parses");
    assert_eq!(shown_strings(&full), ["word0"]);
}

#[test]
fn a_stop_line_that_holds_the_stray_string_ends_the_dictionary() {
    // The line is judged whole, also the bytes past the `(`.
    let data = format!("<< /K 1\n{TEXT_LINE_WITH_STRAY}").into_bytes();
    assert_eq!(dict_end(&data, 0), StringEnd::Recovered(at(&data, "BT")));
    assert_small_and_large_show(&data, &["word0".to_string(), "A".to_string()]);
    let data = b"0.2 << /K 1\n1 0 0 1 5 5 cm (broken\n0.6 g\nBT\n(x) Tj\nET\n";
    assert_eq!(dict_end(data, 4), StringEnd::Recovered(at(data, "1 0 0 1 5 5 cm")));
}

#[test]
fn a_stray_string_past_the_window_leaves_the_dictionary_unclosed() {
    // No stop line comes before the `(`, and the `(` lies past the window of the `<<`.
    let data = format!("<< /K 1\n{}{STRAY_TAIL}", JUNK_LINE.repeat(1_900)).into_bytes();
    assert!(at(&data, "(broken") > 32_768);
    assert_eq!(dict_end(&data, 0), StringEnd::Unclosed);
    // The `(` at the first byte past the window, then at the last byte inside it.
    let data = dictionary_then_at(32_768, STRAY_TAIL);
    assert_eq!(dict_end(&data, 0), StringEnd::Unclosed, "past");
    let data = dictionary_then_at(32_767, STRAY_TAIL);
    assert_eq!(dict_end(&data, 0), StringEnd::Recovered(at(&data, "0.5 sc")), "inside");
}
