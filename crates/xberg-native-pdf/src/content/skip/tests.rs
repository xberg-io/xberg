use super::*;

fn resync_len(data: &[u8]) -> usize {
    StringEnds::new(data).resync_len(data)
}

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
            // The recovery budget of a stream this short is small, and a string after it answers `Unclosed`
            // for a string that would recover: that is the only difference allowed.
            let spent = strings.recovery_budget_spent();
            let got = strings.end(open);
            assert!(
                got == want || (spent && got == StringEnd::Unclosed && matches!(want, StringEnd::Recovered(_))),
                "{got:?} for {want:?} at {open} in {:?}",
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

fn steps_of(scan: impl FnOnce()) -> usize {
    SCAN_STEPS.with(|steps| steps.set(0));
    scan();
    SCAN_STEPS.with(std::cell::Cell::get)
}

#[test]
fn a_hex_string_with_no_end_is_read_once_and_one_before_it_still_closes() {
    let data = b"<41> <42 x <43 y";
    let mut ends = StringEnds::new(data);
    assert_eq!(ends.closing_hex_end(5), None);
    assert_eq!(
        steps_of(|| assert_eq!(ends.closing_hex_end(5), None)),
        0,
        "the same hex string"
    );
    assert_eq!(
        steps_of(|| assert_eq!(ends.closing_hex_end(11), None)),
        0,
        "a later hex string"
    );
    assert_eq!(ends.closing_hex_end(0), Some(4), "an earlier hex string that closes");
}

#[test]
fn a_closed_hex_string_search_serves_later_openers_before_its_gt_once() {
    let data = b"<41 x <42 y > z";
    let mut ends = StringEnds::new(data);
    let end = at(data, ">") + 1;
    assert_eq!(ends.closing_hex_end(0), Some(end));
    let steps = steps_of(|| assert_eq!(ends.closing_hex_end(6), Some(end)));
    assert_eq!(steps, 0, "the second opener shares the first search");
}

#[test]
fn a_crlf_before_the_stop_line_ends_a_dictionary_at_the_line_after_it() {
    let data = b"<< /K 1\r\n0.5 sc\r\n";
    assert_eq!(dict_end(data, 0), StringEnd::Recovered(at(data, "0.5 sc")));
    let lone = b"<< /K 1\r0.5 sc\r";
    assert_eq!(dict_end(lone, 0), StringEnd::Recovered(at(lone, "0.5 sc")));
}

#[test]
fn each_unclosed_string_of_a_dictionary_run_is_read_for_its_paren_only_once() {
    // Every `(` never closes, and no line break gives a stop line. A scan to the end of the data for each `<<`
    // or each `(` would read about `reps` times the length of the stream.
    for piece in [&b"<<("[..], b"<(", b"<<(<", b"<< /K ("] {
        let data = piece.repeat(60_000 / piece.len());
        let mut ends = StringEnds::new(&data);
        let steps = steps_of(|| {
            for open in 0..data.len() {
                match (data[open], data.get(open + 1)) {
                    (b'<', Some(b'<')) => assert_eq!(ends.dict_end(open), StringEnd::Unclosed),
                    (b'<', _) => assert_eq!(ends.hex_string_end(open), StringEnd::Unclosed),
                    _ => {}
                }
            }
        });
        assert!(
            steps <= 24 * data.len(),
            "{}: {} steps for {} bytes",
            String::from_utf8_lossy(piece),
            steps,
            data.len()
        );
    }
}

#[test]
fn nested_dictionaries_that_one_unclosed_string_holds_read_its_recovery_window_within_the_budget() {
    // One record holds every `<<`, so no dictionary scan runs for them. Each answer reads the window of the
    // string, which has no line break, so only the budget bounds the total.
    let mut data = b"<<".repeat(10_000);
    data.push(b'(');
    data.extend(std::iter::repeat_n(b'x', 40_000));
    let mut ends = StringEnds::new(&data);
    let steps = steps_of(|| {
        for open in (0..20_000).step_by(2) {
            assert_eq!(ends.dict_end(open), StringEnd::Unclosed);
        }
    });
    assert!(steps <= 24 * data.len(), "{} steps for {} bytes", steps, data.len());
}

#[test]
fn nested_closed_dictionaries_are_read_within_the_budget_and_then_answer_unclosed() {
    // Every `<<` closes, and none has a record, so a scan from each one reads up to its own `>>`: the scans of a
    // nest read about the square of its length. Only the bytes that a closed dictionary charges bound the sum.
    let depth = 5_000;
    let mut data = b"<<".repeat(depth);
    data.extend(b">>".repeat(depth));
    let mut ends = StringEnds::new(&data);
    assert_eq!(
        ends.dict_end(0),
        StringEnd::Closed(data.len()),
        "the outer dictionary closes"
    );
    let steps = steps_of(|| {
        for open in (2..2 * depth).step_by(2) {
            ends.dict_end(open);
        }
    });
    assert!(steps <= 24 * data.len(), "{} steps for {} bytes", steps, data.len());
    // The budget is spent: the innermost dictionary closes, and the answer is `Unclosed`, so the caller reads it
    // as it did before this module.
    assert_eq!(ends.dict_end(2 * (depth - 1)), StringEnd::Unclosed);
}

#[test]
fn a_run_of_openers_read_from_both_parities_is_read_within_the_budget() {
    // `<<` read from an even and from an odd offset opens a dictionary that never closes in both cases, and the
    // record of one parity does not hold the other. Each scan reads to the end of the data, but the window that
    // a stop line is searched in is far shorter, so only the bytes that the scan charges bound the sum.
    // The `>` closes the lone `<` that the odd parity meets at the end of the run, so that both scans read on.
    let mut data = b"<<".repeat(1_000);
    data.push(b'>');
    data.extend(std::iter::repeat_n(b'x', 600_000));
    let mut ends = StringEnds::new(&data);
    let steps = steps_of(|| {
        for open in 0..1_999 {
            assert_eq!(ends.dict_end(open), StringEnd::Unclosed, "offset {open}");
        }
    });
    assert!(steps <= 24 * data.len(), "{} steps for {} bytes", steps, data.len());
}

#[test]
fn a_scan_that_runs_out_of_budget_spends_what_it_read() {
    // Every scan of the run reads to the end of the data, about 100,000 bytes, and the record of one parity does
    // not hold the other. The budget is eight bytes for each byte of the data, so some scan finds less than its own
    // length left and stops there. That scan charges what it read, and the scans after it answer `Unclosed` at
    // once; without the charge, each of them reads the rest again, and the steps pass the budget. The padding in
    // front of the run moves the point where the budget ends, so that some length leaves much of a scan over.
    for pad in (0..8).map(|k| k * 1_600) {
        let mut data = vec![b'x'; pad];
        data.extend(b"<<".repeat(1_000));
        data.push(b'>');
        data.extend(std::iter::repeat_n(b'x', 98_000));
        let mut ends = StringEnds::new(&data);
        let steps = steps_of(|| {
            for open in pad..pad + 1_999 {
                assert_eq!(ends.dict_end(open), StringEnd::Unclosed, "pad {pad}, offset {open}");
            }
        });
        let budget = RECOVERY_SCAN_BUDGET_PER_BYTE * data.len();
        assert!(
            steps <= budget + 4_096,
            "pad {pad}: {} steps for a budget of {}",
            steps,
            budget
        );
    }
}

/// Twenty dictionaries that never close, one per line, then `rest`; the data and the offsets of the `<<`.
fn openers_then(rest: &[u8]) -> (Vec<u8>, Vec<usize>) {
    let mut data = b"<<\n".repeat(20);
    data.extend_from_slice(rest);
    (data, (0..20).map(|n| 3 * n).collect())
}

/// A line with a dictionary that closes; the junk operands before the operator keep it from being a stop line.
const CLOSED_LINE: &[u8] = b"/N 1 /N 2 /P << /MCID 0 >> BDC BT /F1 10 Tf (C) Tj ET EMC";

#[test]
fn a_walk_that_stops_at_a_stray_string_too_long_to_judge_reads_none_of_it() {
    // The line of the stray `(` runs on past the lookahead, so no walk can judge it, and none hands the `(` to
    // the string rule: that scan would read the lookahead for each dictionary and spend the budget.
    let mut rest = b"(".to_vec();
    rest.extend(std::iter::repeat_n(b'x', 33_000));
    rest.push(b'\n');
    rest.extend_from_slice(CLOSED_LINE);
    rest.push(b'\n');
    let (data, openers) = openers_then(&rest);
    let mut ends = StringEnds::new(&data);
    for open in openers {
        assert_eq!(ends.dict_end(open), StringEnd::Unclosed, "offset {open}");
    }
    assert!(!ends.recovery_budget_spent());
    let closed = at(&data, "<< /MCID");
    assert_eq!(ends.dict_end(closed), StringEnd::Closed(at(&data, " BDC")));
}

#[test]
fn a_walk_reads_a_last_line_with_no_line_break_against_the_budget() {
    // The last line ends at the end of the data, so each walk reads it like any line, and its bytes count
    // against the budget: after the twenty walks it is spent, and the dictionary that closes answers `Unclosed`.
    let mut rest = vec![b' '; 30_000];
    rest.extend_from_slice(CLOSED_LINE);
    let (data, openers) = openers_then(&rest);
    let mut ends = StringEnds::new(&data);
    for open in openers {
        assert_eq!(ends.dict_end(open), StringEnd::Unclosed, "offset {open}");
    }
    assert!(ends.recovery_budget_spent());
    assert_eq!(ends.dict_end(at(&data, "<< /MCID")), StringEnd::Unclosed);
}

/// A line that is no stop line, 59 bytes of filler.
fn filler_lines(count: usize) -> Vec<u8> {
    [&[b'x'; 59][..], b"\n"].concat().repeat(count)
}

/// `opener`, a stop line, `gap` bytes of filler lines, then `closer` and a line that follows it.
fn closing_after_gap(opener: &str, gap: usize, closer: &str) -> Vec<u8> {
    let mut data = format!("{opener}\n0.5 sc\n").into_bytes();
    data.extend(filler_lines(gap / 60));
    data.extend_from_slice(format!("{closer}\nBT\n(x) Tj\nET\n").as_bytes());
    data
}

#[test]
fn a_dictionary_that_closes_is_closed_or_unclosed_by_the_budget_left_and_never_cut() {
    // The `>>` lies past the lookahead, so the stop line (`0.5 sc`) inside the dictionary is the only thing that
    // could cut it. A dictionary of 75 bytes and one of 40,000 follow twenty openers that spend most of the budget.
    let far = closing_after_gap("<< /K 2", 40_000, ">> BDC");
    let fresh = StringEnds::new(&far).dict_end(0);
    assert_eq!(fresh, StringEnd::Closed(at(&far, " BDC")), "budget untouched");
    let mut body = filler_lines(560);
    body.extend_from_slice(b"<< /K 1\n0.5 sc\n>> BDC\n");
    body.extend_from_slice(&far);
    let (data, openers) = openers_then(&body);
    let budget = RECOVERY_SCAN_BUDGET_PER_BYTE * data.len();
    let mut ends = StringEnds::new(&data);
    for open in openers {
        ends.dict_end(open);
        if budget.saturating_sub(ends.recovery_scanned) < 40_000 {
            break;
        }
    }
    let left = budget.saturating_sub(ends.recovery_scanned);
    assert!((100..40_000).contains(&left), "{left} bytes left");
    let (near_at, far_at) = (at(&data, "<< /K 1"), at(&data, "<< /K 2"));
    assert_eq!(
        ends.dict_end(near_at),
        StringEnd::Closed(at(&data, " BDC")),
        "{left} left"
    );
    assert_eq!(ends.dict_end(far_at), StringEnd::Unclosed, "{left} left, not Recovered");
    assert!(ends.recovery_budget_spent(), "the refused scan spends what is left");
}

#[test]
fn a_hex_string_that_closes_is_closed_whatever_the_budget() {
    let tail = closing_after_gap("<4142", 40_000, "> Tj");
    let mut body = filler_lines(560);
    body.extend_from_slice(&tail);
    let (data, openers) = openers_then(&body);
    let mut ends = StringEnds::new(&data);
    for open in openers {
        ends.dict_end(open);
    }
    assert!(ends.recovery_budget_spent());
    let open = at(&data, "<4142");
    assert_eq!(ends.hex_string_end(open), StringEnd::Closed(at(&data, " Tj")));
}

#[test]
fn an_unclosed_string_ends_at_its_stop_line_whatever_the_budget() {
    let mut body = filler_lines(560);
    body.extend_from_slice(b"(broken\n0.5 sc\nBT\n(x) Tj\nET\n");
    let (data, openers) = openers_then(&body);
    let mut ends = StringEnds::new(&data);
    for open in openers {
        ends.dict_end(open);
    }
    assert!(ends.recovery_budget_spent());
    let open = at(&data, "(broken");
    assert_eq!(
        ends.end(open),
        literal_string_end(&data, open),
        "the answer with no budget"
    );
    assert_eq!(ends.end(open), StringEnd::Recovered(at(&data, "0.5 sc")));
}

#[test]
fn the_ctm_scan_reads_a_dictionary_to_its_end_after_the_budget_is_spent() {
    let far = closing_after_gap("<< /K 2", 40_000, ">> BDC");
    let mut body = filler_lines(560);
    body.extend_from_slice(&far);
    let (data, openers) = openers_then(&body);
    let mut ends = StringEnds::new(&data);
    for open in openers {
        ends.dict_end(open);
    }
    assert!(ends.recovery_budget_spent());
    let open = at(&data, "<< /K 2");
    assert_eq!(
        ends.dict_end_as(open, BaseRead::ToClose),
        StringEnd::Closed(at(&data, " BDC"))
    );
    assert_eq!(
        ends.dict_end(open),
        StringEnd::Unclosed,
        "the ET search keeps the budget"
    );
}

#[test]
fn a_run_of_openers_read_from_both_parities_is_read_once_by_the_graphics_region_scan() {
    // The scan of this call site has no budget, so only the record of each parity keeps it from reading the
    // rest of the data again for each `<<`. ~keep
    let mut data = b"<<".repeat(1_000);
    data.push(b'>');
    data.extend(std::iter::repeat_n(b'x', 600_000));
    let mut ends = StringEnds::new(&data);
    let steps = steps_of(|| {
        for open in 0..1_999 {
            assert_eq!(
                ends.dict_end_as(open, BaseRead::ToCloseAndString),
                StringEnd::Unclosed,
                "offset {open}"
            );
        }
    });
    assert!(steps <= 24 * data.len(), "{} steps for {} bytes", steps, data.len());
}

#[test]
fn the_stop_line_index_answers_every_string_as_the_one_string_rule_does() {
    // Long lines put stop lines on both sides of the window of many strings; escapes and line breaks of every
    // form test that one walk serves every `(`. The strings are asked forward, and backward of a second record,
    // whose index grows toward the start of the data. ~keep
    let long_line = [&[b'x'; 3_000][..], b"\n"].concat();
    let pieces: [&[u8]; 10] = [
        b"(",
        b"\\(",
        b"\\\\",
        b"\\\r\n",
        b"\n0 0 m\n",
        b"\r0.5 g\r",
        b"\r\n",
        &[b'y'; 6_000],
        &long_line,
        b")",
    ];
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut recovered = 0;
    let mut unclosed = 0;
    for _ in 0..24 {
        let mut data = Vec::new();
        while data.len() < 40_000 {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            data.extend_from_slice(pieces[(seed >> 33) as usize % pieces.len()]);
        }
        let opens: Vec<usize> = (0..data.len()).filter(|&i| data[i] == b'(').collect();
        let (mut forward, mut backward) = (StringEnds::new(&data), StringEnds::new(&data));
        for &open in &opens {
            let want = literal_string_end(&data, open);
            recovered += usize::from(matches!(want, StringEnd::Recovered(_)));
            unclosed += usize::from(want == StringEnd::Unclosed);
            assert_eq!(forward.end(open), want, "forward, at {open}");
        }
        for &open in opens.iter().rev() {
            assert_eq!(
                backward.end(open),
                literal_string_end(&data, open),
                "backward, at {open}"
            );
        }
    }
    assert!(
        recovered > 0 && unclosed > 0,
        "{recovered} recovered, {unclosed} unclosed"
    );
}

#[test]
fn a_dictionary_that_two_scans_hold_ends_at_the_same_stop_line_after_either() {
    // The scan from the second `<` reads `<4>` as plain bytes, and the scan from the first `<` reads it as a hex
    // string. Both hold the last `<<`, and both name the string that ends it. ~keep
    let data = b"<<<4> << /K (broken\n0.5 sc\n";
    let last = at(data, "<< /K");
    let want = StringEnd::Recovered(at(data, "0.5 sc"));
    assert_eq!(dict_end(data, last), want, "asked first");
    for order in [[0, 1], [1, 0]] {
        let mut ends = StringEnds::new(data);
        for open in order {
            assert_eq!(ends.dict_end(open), want, "the `<<` at {open}");
        }
        assert_eq!(ends.dict_end(last), want, "after the scans from {order:?}");
    }
}
