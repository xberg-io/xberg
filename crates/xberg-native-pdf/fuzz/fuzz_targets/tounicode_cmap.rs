//! Parse a ToUnicode CMap.

#![no_main]

use libfuzzer_sys::fuzz_target;
use xberg_native_pdf::fonts::parse_tounicode_cmap;

fuzz_target!(|data: &[u8]| {
    let _ = parse_tounicode_cmap(data);
});
