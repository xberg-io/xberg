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
