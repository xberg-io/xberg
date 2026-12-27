//! Decode a CCITT fax stream. The first six bytes are the decode parameters.

#![no_main]

use libfuzzer_sys::fuzz_target;
use xberg_native_pdf::decoders::CcittParams;
use xberg_native_pdf::extractors::ccitt_bilevel::decompress_ccitt;

fuzz_target!(|data: &[u8]| {
    let Some((&[k, columns_high, columns_low, rows_high, rows_low, flags], stream)) = data.split_first_chunk::<6>()
    else {
        return;
    };
    let rows = u16::from_be_bytes([rows_high, rows_low]);
    let params = CcittParams {
        k: i64::from(i8::from_be_bytes([k])),
        columns: u32::from(u16::from_be_bytes([columns_high, columns_low])),
        rows: (rows > 0).then_some(u32::from(rows)),
        black_is_1: flags & 1 != 0,
        end_of_line: flags & 2 != 0,
        encoded_byte_align: flags & 4 != 0,
        end_of_block: flags & 8 != 0,
    };
    let _ = decompress_ccitt(stream, &params);
});
