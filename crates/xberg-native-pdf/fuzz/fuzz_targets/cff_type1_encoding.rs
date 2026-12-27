//! Read the built-in encoding of an embedded CFF or Type 1 font program.

#![no_main]

use libfuzzer_sys::fuzz_target;
use xberg_native_pdf::fonts::cff_encoding::{parse_cff_encoding, parse_cff_gid_mapping};
use xberg_native_pdf::fonts::type1_encoding::parse_type1_encoding;

fuzz_target!(|data: &[u8]| {
    let _ = parse_cff_encoding(data);
    let _ = parse_cff_gid_mapping(data);
    let _ = parse_type1_encoding(data);
});
