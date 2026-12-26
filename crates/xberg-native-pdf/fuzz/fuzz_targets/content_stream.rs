//! Parse a content stream with each of the parser entry points.

#![no_main]

use libfuzzer_sys::fuzz_target;
use xberg_native_pdf::content::parser::{
    parse_and_execute_text_only, parse_content_stream, parse_content_stream_images_only,
    parse_content_stream_paths_only,
};

fuzz_target!(|data: &[u8]| {
    let _ = parse_content_stream(data);
    let _ = parse_content_stream_images_only(data);
    let _ = parse_content_stream_paths_only(data);
    let _ = parse_and_execute_text_only(data, |_| Ok(()));
});
