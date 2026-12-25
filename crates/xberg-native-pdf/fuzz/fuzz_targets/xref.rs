//! Parse a cross-reference section and rebuild a table by scanning the file.

#![no_main]

use std::io::Cursor;

use libfuzzer_sys::fuzz_target;
use xberg_native_pdf::xref::{find_xref_offset, parse_xref};
use xberg_native_pdf::xref_reconstruction::reconstruct_xref;

fuzz_target!(|data: &[u8]| {
    let mut reader = Cursor::new(data);
    // Offset 0 reaches the section parsers without a `startxref` trailer. ~keep
    let _ = parse_xref(&mut reader, 0);
    if let Ok(offset) = find_xref_offset(&mut reader) {
        let _ = parse_xref(&mut reader, offset);
    }
    let _ = reconstruct_xref(&mut reader);
});
