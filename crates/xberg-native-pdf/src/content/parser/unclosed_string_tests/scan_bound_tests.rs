//! The scanners at a bound: streams sized or cut so that the cost of a scan, a spent scan budget or the end of
//! the data decides the answer.

use super::*;

#[allow(deprecated)]
#[test]
fn the_graphics_region_scan_reads_many_dictionaries_that_never_close_in_bounded_time() {
    // The string after each `<<` holds the rest of the data, so each `<<` has a record of its own. A search of
    // every record for each `<<` takes minutes at this size; the 60,000 bytes of the hostile-stream test hide it. ~keep
    let data = hostile_stream(b"<< /K (", 480_000 / 7);
    assert_scan_is_bounded("text only parser", &data, |data| {
        let _ = parse_content_stream_text_only(data);
    });
    assert_scan_is_bounded("text executor", &data, |data| {
        let _ = parse_and_execute_text_only(data, |_| Ok(()));
    });
    assert_scan_is_bounded("images parser", &data, |data| {
        let _ = parse_content_stream_images_only(data);
    });
}

#[test]
fn repeated_broken_inline_image_dictionaries_keep_the_following_text_in_bounded_time() {
    let mut data = b"BI /X < EI ".repeat(15_000);
    data.extend_from_slice(b"\nBT /F1 12 Tf (ok) Tj ET\n");
    assert_scan_is_bounded("full parser", &data, |data| {
        let ops = parse_content_stream(data).expect("the stream parses");
        assert_eq!(shown_strings(&ops), ["ok"]);
    });
    assert_scan_is_bounded("text only parser", &data, |data| {
        let ops = parse_content_stream_text_only(data).expect("the stream parses");
        assert_eq!(shown_strings(&ops), ["ok"]);
    });
    assert_scan_is_bounded("text executor", &data, |data| {
        let mut shown = Vec::new();
        parse_and_execute_text_only(data, |op| {
            if let Operator::Tj { text } = op {
                shown.push(String::from_utf8_lossy(&text).into_owned());
            }
            Ok(())
        })
        .expect("the stream executes");
        assert_eq!(shown, ["ok"]);
    });
    assert_scan_is_bounded("paths parser", &data, |data| {
        let _ = parse_content_stream_paths_only(data);
    });
    assert_scan_is_bounded("images parser", &data, |data| {
        let _ = parse_content_stream_images_only(data);
    });
}

#[test]
fn a_text_object_between_an_unclosed_dictionary_and_its_string_is_dropped_after_the_budget_is_spent() {
    // The text passes read this dictionary before this change, to the stop line of its string, so they do it at
    // any budget. A pass that moves on by one byte instead shows the text object inside the dictionary. ~keep
    let data = spent_then(b"/Span << /K 1 BT /F1 10 Tf (ghost) Tj ET (broken\n0.5 sc\n");
    let fill = Operator::SetFillColor { components: vec![0.5] };
    let [_, text_only, executed] = ops_of_every_text_pass(&data);
    for (pass, ops) in [("text-only", text_only), ("text executor", executed)] {
        assert_eq!(shown_strings(&ops), ["hello"], "{pass}");
        assert!(ops.contains(&fill), "{pass}: no fill in {ops:?}");
    }
}

#[test]
fn a_stop_line_that_ends_with_the_data_ends_an_unclosed_string() {
    for stray in ["(broken\n", "(broken\r\n"] {
        let last = format!("BT\n(hello) Tj\nET\n{stray}0.5 sc");
        let ops = parse_content_stream(last.as_bytes()).expect("the stream parses");
        let with_break = parse_content_stream(format!("{last}\n").as_bytes()).expect("the stream parses");
        assert_eq!(
            ops, with_break,
            "{stray:?}: the same stream with a line break at its end"
        );
        assert_eq!(
            ops.last(),
            Some(&Operator::SetFillColor { components: vec![0.5] }),
            "{stray:?}"
        );
    }
}
