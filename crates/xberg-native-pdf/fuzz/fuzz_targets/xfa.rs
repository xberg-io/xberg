//! Parse the XML of an XFA form.

#![no_main]

use libfuzzer_sys::fuzz_target;
use xberg_native_pdf::xfa::XfaParser;

fuzz_target!(|data: &[u8]| {
    let _ = XfaParser::new().parse(data);
});
