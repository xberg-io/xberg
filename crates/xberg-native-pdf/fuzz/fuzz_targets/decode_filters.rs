//! Run a chain of stream filters. The first four bytes pick the filters and the predictor.

#![no_main]

use libfuzzer_sys::fuzz_target;
use xberg_native_pdf::ResourceLimits;
use xberg_native_pdf::decoders::{DecodeParams, decode_stream_with_options};

const FILTERS: [&str; 10] = [
    "FlateDecode",
    "ASCIIHexDecode",
    "ASCII85Decode",
    "LZWDecode",
    "RunLengthDecode",
    "DCTDecode",
    "CCITTFaxDecode",
    "JBIG2Decode",
    "JPXDecode",
    "BrotliDecode",
];

const PREDICTORS: [i64; 8] = [1, 2, 10, 11, 12, 13, 14, 15];

fuzz_target!(|data: &[u8]| {
    let Some((&[first, second, predictor, columns], stream)) = data.split_first_chunk::<4>() else {
        return;
    };
    let mut filters = vec![FILTERS[usize::from(first) % FILTERS.len()].to_string()];
    // A second byte past the table leaves a chain of one filter. ~keep
    if let Some(name) = FILTERS.get(usize::from(second) % (FILTERS.len() * 2)) {
        filters.push((*name).to_string());
    }
    let params = DecodeParams {
        predictor: PREDICTORS[usize::from(predictor) % PREDICTORS.len()],
        columns: usize::from(columns),
        colors: usize::from(predictor >> 6) + 1,
        bits_per_component: 8,
    };
    let limits = ResourceLimits::default().with_max_decompressed_size(16 << 20);
    let _ = decode_stream_with_options(stream, &filters, Some(&params), Some(&limits));
});
