//! The work of the recovery scans on streams whose objects never end, measured in scan steps.

use super::*;
use crate::content::skip::SCAN_STEPS;

fn scan_steps(scan: impl FnOnce()) -> usize {
    SCAN_STEPS.with(|steps| steps.set(0));
    scan();
    SCAN_STEPS.with(std::cell::Cell::get)
}

#[test]
fn prescan_reads_a_run_of_unterminated_text_objects_a_bounded_number_of_times() {
    let data = b"BT\n".repeat(10_000);
    let steps = scan_steps(|| {
        let result = prescan_text_regions(&data, MAX_OPERATORS, &mut |_| false);
        assert!(
            result.is_none(),
            "overlapping regions leave the stream to the full parse"
        );
    });
    assert!(steps >= data.len(), "the search for ET reads the stream: {steps}");
    assert!(steps < 4 * data.len(), "{steps} scan steps for {} bytes", data.len());
}

#[test]
fn prescan_keeps_one_region_for_each_long_text_object() {
    let mut data = b"1 0 0 1 0 0 cm\n".to_vec();
    for _ in 0..3 {
        data.extend_from_slice(b"BT\n");
        data.extend_from_slice(&b"0 0 Td\n".repeat(1000));
        data.extend_from_slice(b"ET\n");
    }
    let result =
        prescan_text_regions(&data, MAX_OPERATORS, &mut |_| false).expect("disjoint regions are within the budget");
    assert_eq!(result.regions().len(), 3);
}

#[test]
fn prescan_leaves_more_text_positions_than_the_operator_cap_to_the_full_parse() {
    let data = b"BT ET\n".repeat(MAX_OPERATORS + 1);
    assert!(prescan_text_regions(&data, MAX_OPERATORS, &mut |_| false).is_none());
}

#[test]
fn et_search_answers_as_a_new_search_does() {
    let data = b"BT BT (a) Tj ET BT ET BT BT";
    let mut search = EtSearch::default();
    for start in 0..=data.len() {
        assert_eq!(search.find(data, start), find_matching_et(data, start), "start {start}");
    }
}

#[test]
fn inline_images_with_no_end_are_searched_for_ei_once() {
    let data = b"BI ID x\n".repeat(10_000);
    type Scan = fn(&[u8]);
    let parsers: [(&str, Scan); 4] = [
        ("full", |data| {
            parse_content_stream(data).expect("the stream parses");
        }),
        ("paths", |data| {
            parse_content_stream_paths_only(data).expect("the stream parses");
        }),
        ("images", |data| {
            parse_content_stream_images_only(data).expect("the stream parses");
        }),
        ("text", |data| {
            parse_and_execute_text_only(data, |_| Ok(())).expect("the stream parses");
        }),
    ];
    for (name, parse) in parsers {
        let steps = scan_steps(|| parse(&data));
        assert!(steps > data.len() / 2, "{name}: the first image is searched: {steps}");
        assert!(
            steps < 4 * data.len(),
            "{name}: {steps} scan steps for {} bytes",
            data.len()
        );
    }
}

#[test]
fn do_operand_lex_stays_inside_its_window_after_an_unclosed_opener() {
    let paints = 10_000;
    for line in [&b"[ /Im0 Do\n"[..], b"( /Im0 Do\n"] {
        let data = line.repeat(paints);
        let name = String::from_utf8_lossy(line);
        let steps = scan_steps(|| {
            assert!(
                prescan_text_regions(&data, MAX_OPERATORS, &mut |_| false).is_none(),
                "{name}: Do dominates"
            );
        });
        assert!(steps >= paints, "{name}: each paint is lexed: {steps}");
        assert!(steps < 4 * DO_LEX_WINDOW * paints, "{name}: {steps} scan steps");
        let last_paint = data.len() - b"Do\n".len();
        assert_eq!(
            do_operand_start(&data, last_paint),
            last_paint - b"/Im0 ".len(),
            "{name}: the name before the paint is kept"
        );
    }
}

#[test]
fn a_run_of_open_arrays_is_read_a_bounded_number_of_times() {
    let data = b"[ /a ".repeat(4_000);
    let steps = scan_steps(|| {
        parse_and_execute_text_only(&data, |_| Ok(())).expect("the stream parses");
    });
    assert!(steps >= data.len(), "the first array is read to the end: {steps}");
    assert!(steps < 4 * data.len(), "{steps} scan steps for {} bytes", data.len());
}
