//! BZZ decompression for DjVu chunks.
//!
//! A BZZ stream is a sequence of blocks. Each block is a Burrows-Wheeler transform, ranked by a
//! move-to-front list and coded with the adaptive binary ZP coder. The algorithms and the coder
//! tables are those of the DjVu 3 specification.

use crate::security::{SecurityBudget, SecurityError};

/// Largest block the format allows.
const MAX_BLOCK_BYTES: usize = 4 * 1024 * 1024;
/// Bytes the coder may read past its input. The encoder drops the tail it can imply, so a valid
/// stream needs a few; a truncated one would decode padding up to the block size.
const MAX_PADDING_BYTES: usize = 32;
/// Symbols processed between two charges to the iteration budget.
const SYMBOLS_PER_STEP: usize = 4096;
const BLOCK_SIZE_BITS: u32 = 24;
const CONTEXTS: usize = 260;
/// Contexts of each of the first two ranks, chosen by the previous rank.
const LEADING_CONTEXTS: usize = 3;
const MAX_RANK_BITS: u32 = 7;
/// Rank that stands for the end-of-block marker instead of a byte.
const MARKER_RANK: usize = 256;
/// Ranks ordered by frequency instead of recency.
const FREQUENCY_RANKS: usize = 4;
const FREQUENCY_LIMIT: u32 = 0x1000_0000;
const FREQUENCY_RESCALE: u32 = 24;

/// Decompress `input`, charging `budget` for every block before it is allocated.
///
/// Returns `None` when the stream is malformed or truncated.
pub(super) fn decode(input: &[u8], budget: &mut SecurityBudget) -> Result<Option<Vec<u8>>, SecurityError> {
    let mut coder = ZpDecoder::new(input);
    let mut contexts = [0u8; CONTEXTS];
    let mut output = Vec::new();
    loop {
        budget.step()?;
        let size = coder.raw_bits(BLOCK_SIZE_BITS);
        if coder.is_exhausted() || size > MAX_BLOCK_BYTES {
            return Ok(None);
        }
        if size == 0 {
            return Ok(Some(output));
        }
        budget.account_text(size - 1)?;
        let Some((ranked, marker)) = decode_ranks(&mut coder, &mut contexts, size, budget)? else {
            return Ok(None);
        };
        if !append_inverse_transform(&ranked, marker, &mut output, budget)? {
            return Ok(None);
        }
    }
}

/// Decode the transformed bytes of one block and the position of its end marker.
fn decode_ranks(
    coder: &mut ZpDecoder<'_>,
    contexts: &mut [u8; CONTEXTS],
    size: usize,
    budget: &mut SecurityBudget,
) -> Result<Option<(Vec<u8>, usize)>, SecurityError> {
    let mut adaptation_shift = 0;
    while adaptation_shift < 2 && coder.raw_bit() {
        adaptation_shift += 1;
    }

    let mut order: [u8; 256] = std::array::from_fn(|index| index as u8);
    let mut frequencies = [0u32; FREQUENCY_RANKS];
    let mut increment = 4u32;
    let mut rank = LEADING_CONTEXTS;
    let mut marker = None;
    let mut bytes = Vec::with_capacity(size);
    for position in 0..size {
        if position % SYMBOLS_PER_STEP == 0 {
            budget.step()?;
        }
        rank = decode_rank(coder, contexts, rank);
        if coder.is_exhausted() {
            return Ok(None);
        }
        if rank == MARKER_RANK {
            if marker.replace(position).is_some() {
                return Ok(None);
            }
            bytes.push(0);
            continue;
        }
        let byte = order[rank];
        bytes.push(byte);

        increment += increment >> adaptation_shift;
        if increment > FREQUENCY_LIMIT {
            increment >>= FREQUENCY_RESCALE;
            for frequency in &mut frequencies {
                *frequency >>= FREQUENCY_RESCALE;
            }
        }
        let frequency = increment + frequencies.get(rank).copied().unwrap_or(0);
        let mut slot = rank;
        if slot >= FREQUENCY_RANKS {
            order.copy_within(FREQUENCY_RANKS - 1..slot, FREQUENCY_RANKS);
            slot = FREQUENCY_RANKS - 1;
        }
        while slot > 0 && frequency >= frequencies[slot - 1] {
            order[slot] = order[slot - 1];
            frequencies[slot] = frequencies[slot - 1];
            slot -= 1;
        }
        order[slot] = byte;
        frequencies[slot] = frequency;
    }
    Ok(marker.map(|marker| (bytes, marker)))
}

fn decode_rank(coder: &mut ZpDecoder<'_>, contexts: &mut [u8; CONTEXTS], previous: usize) -> usize {
    let leading = previous.min(LEADING_CONTEXTS - 1);
    if coder.bit(&mut contexts[leading]) {
        return 0;
    }
    if coder.bit(&mut contexts[LEADING_CONTEXTS + leading]) {
        return 1;
    }
    let mut base = 2 * LEADING_CONTEXTS;
    for bits in 1..=MAX_RANK_BITS {
        let first_rank = 1 << bits;
        if coder.bit(&mut contexts[base]) {
            let mut node = 1;
            while node < first_rank {
                node = (node << 1) | usize::from(coder.bit(&mut contexts[base + node]));
            }
            // The leading one bit of `node` equals `first_rank`.
            return node;
        }
        base += first_rank;
    }
    MARKER_RANK
}

/// Invert the Burrows-Wheeler transform and append the block. Returns `false` when the
/// permutation does not end at the marker.
fn append_inverse_transform(
    bytes: &[u8],
    marker: usize,
    output: &mut Vec<u8>,
    budget: &mut SecurityBudget,
) -> Result<bool, SecurityError> {
    let mut counts = [0u32; 256];
    // How often the byte at each position occurred before it.
    let mut occurrences = vec![0u32; bytes.len()];
    for (position, (&byte, occurrence)) in bytes.iter().zip(&mut occurrences).enumerate() {
        if position % SYMBOLS_PER_STEP == 0 {
            budget.step()?;
        }
        if position != marker {
            *occurrence = counts[usize::from(byte)];
            counts[usize::from(byte)] += 1;
        }
    }
    // The marker sorts before every byte.
    let mut next = 1;
    let starts = counts.map(|count| {
        let start = next;
        next += count;
        start
    });

    let base = output.len();
    let end = base + bytes.len() - 1;
    output.resize(end, 0);
    let mut position = 0;
    for (written, slot) in output[base..end].iter_mut().rev().enumerate() {
        if written % SYMBOLS_PER_STEP == 0 {
            budget.step()?;
        }
        if position == marker {
            return Ok(false);
        }
        *slot = bytes[position];
        position = (starts[usize::from(bytes[position])] + occurrences[position]) as usize;
    }
    Ok(position == marker)
}

/// The ZP binary arithmetic decoder.
struct ZpDecoder<'a> {
    input: std::slice::Iter<'a, u8>,
    interval: u32,
    code: u32,
    buffer: u8,
    buffered_bits: u32,
    padding: usize,
}

impl<'a> ZpDecoder<'a> {
    fn new(input: &'a [u8]) -> Self {
        let mut decoder = Self {
            input: input.iter(),
            interval: 0,
            code: 0,
            buffer: 0,
            buffered_bits: 0,
            padding: 0,
        };
        for _ in 0..u16::BITS {
            decoder.code = (decoder.code << 1) | decoder.next_input_bit();
        }
        decoder
    }

    /// Whether the decoder is running on padding instead of input.
    fn is_exhausted(&self) -> bool {
        self.padding > MAX_PADDING_BYTES
    }

    fn next_input_bit(&mut self) -> u32 {
        if self.buffered_bits == 0 {
            self.buffer = self.input.next().copied().unwrap_or_else(|| {
                self.padding += 1;
                u8::MAX
            });
            self.buffered_bits = u8::BITS;
        }
        self.buffered_bits -= 1;
        u32::from(self.buffer >> self.buffered_bits) & 1
    }

    fn shift(&mut self) {
        self.interval = (self.interval << 1) & 0xffff;
        self.code = ((self.code << 1) | self.next_input_bit()) & 0xffff;
    }

    /// Split the interval at `split`. Returns `true` for the upper, unlikely part.
    fn take_unlikely(&mut self, split: u32) -> bool {
        if split <= self.code {
            self.interval = split;
            self.shift();
            return false;
        }
        self.interval += 0x1_0000 - split;
        self.code += 0x1_0000 - split;
        while self.interval >= 0x8000 {
            self.shift();
        }
        true
    }

    /// Decode one bit with an adaptive context.
    fn bit(&mut self, context: &mut u8) -> bool {
        let state = usize::from(*context);
        let likely = state & 1 != 0;
        let split = self.interval + u32::from(DELTA[state]);
        if split <= self.code && split < 0x8000 {
            self.interval = split;
            return likely;
        }
        let split = split.min(0x6000 + ((self.interval + split) >> 2));
        let advances = THRESHOLD
            .get(state)
            .is_none_or(|&threshold| self.interval >= u32::from(threshold));
        if self.take_unlikely(split) {
            *context = NEXT_UNLIKELY[state];
            return !likely;
        }
        if advances {
            *context = NEXT_LIKELY[state];
        }
        likely
    }

    /// Decode one bit without a context.
    fn raw_bit(&mut self) -> bool {
        self.take_unlikely(0x8000 + (self.interval >> 1))
    }

    fn raw_bits(&mut self, count: u32) -> usize {
        (0..count).fold(0, |value, _| (value << 1) | usize::from(self.raw_bit()))
    }
}

/// Interval increment of each adaptation state.
const DELTA: [u16; 251] = [
    0x8000, 0x8000, 0x8000, 0x6bbd, 0x6bbd, 0x5d45, 0x5d45, 0x51b9, 0x51b9, 0x4813, 0x4813, 0x3fd5, 0x3fd5, 0x38b1,
    0x38b1, 0x3275, 0x3275, 0x2cfd, 0x2cfd, 0x2825, 0x2825, 0x23ab, 0x23ab, 0x1f87, 0x1f87, 0x1bbb, 0x1bbb, 0x1845,
    0x1845, 0x1523, 0x1523, 0x1253, 0x1253, 0x0fcf, 0x0fcf, 0x0d95, 0x0d95, 0x0b9d, 0x0b9d, 0x09e3, 0x09e3, 0x0861,
    0x0861, 0x0711, 0x0711, 0x05f1, 0x05f1, 0x04f9, 0x04f9, 0x0425, 0x0425, 0x0371, 0x0371, 0x02d9, 0x02d9, 0x0259,
    0x0259, 0x01ed, 0x01ed, 0x0193, 0x0193, 0x0149, 0x0149, 0x010b, 0x010b, 0x00d5, 0x00d5, 0x00a5, 0x00a5, 0x007b,
    0x007b, 0x0057, 0x0057, 0x003b, 0x003b, 0x0023, 0x0023, 0x0013, 0x0013, 0x0007, 0x0007, 0x0001, 0x0001, 0x5695,
    0x24ee, 0x8000, 0x0d30, 0x481a, 0x0481, 0x3579, 0x017a, 0x24ef, 0x007b, 0x1978, 0x0028, 0x10ca, 0x000d, 0x0b5d,
    0x0034, 0x078a, 0x00a0, 0x050f, 0x0117, 0x0358, 0x01ea, 0x0234, 0x0144, 0x0173, 0x0234, 0x00f5, 0x0353, 0x00a1,
    0x05c5, 0x011a, 0x03cf, 0x01aa, 0x0285, 0x0286, 0x01ab, 0x03d3, 0x011a, 0x05c5, 0x00ba, 0x08ad, 0x007a, 0x0ccc,
    0x01eb, 0x1302, 0x02e6, 0x1b81, 0x045e, 0x24ef, 0x0690, 0x2865, 0x09de, 0x3987, 0x0dc8, 0x2c99, 0x10ca, 0x3b5f,
    0x0b5d, 0x5695, 0x078a, 0x8000, 0x050f, 0x24ee, 0x0358, 0x0d30, 0x0234, 0x0481, 0x0173, 0x017a, 0x00f5, 0x007b,
    0x00a1, 0x0028, 0x011a, 0x000d, 0x01aa, 0x0034, 0x0286, 0x00a0, 0x03d3, 0x0117, 0x05c5, 0x01ea, 0x08ad, 0x0144,
    0x0ccc, 0x0234, 0x1302, 0x0353, 0x1b81, 0x05c5, 0x24ef, 0x03cf, 0x2b74, 0x0285, 0x201d, 0x01ab, 0x1715, 0x011a,
    0x0fb7, 0x00ba, 0x0a67, 0x01eb, 0x06e7, 0x02e6, 0x0496, 0x045e, 0x030d, 0x0690, 0x0206, 0x09de, 0x0155, 0x0dc8,
    0x00e1, 0x2b74, 0x0094, 0x201d, 0x0188, 0x1715, 0x0252, 0x0fb7, 0x0383, 0x0a67, 0x0547, 0x06e7, 0x07e2, 0x0496,
    0x0bc0, 0x030d, 0x1178, 0x0206, 0x19da, 0x0155, 0x24ef, 0x00e1, 0x320e, 0x0094, 0x432a, 0x0188, 0x447d, 0x0252,
    0x5ece, 0x0383, 0x8000, 0x0547, 0x481a, 0x07e2, 0x3579, 0x0bc0, 0x24ef, 0x1178, 0x1978, 0x19da, 0x2865, 0x24ef,
    0x3987, 0x320e, 0x2c99, 0x432a, 0x3b5f, 0x447d, 0x5695, 0x5ece, 0x8000, 0x8000, 0x5695, 0x481a, 0x481a,
];

/// Interval above which a likely symbol advances the state. States past the end always advance.
const THRESHOLD: [u16; 83] = [
    0x0000, 0x0000, 0x0000, 0x10a5, 0x10a5, 0x1f28, 0x1f28, 0x2bd3, 0x2bd3, 0x36e3, 0x36e3, 0x408c, 0x408c, 0x48fd,
    0x48fd, 0x505d, 0x505d, 0x56d0, 0x56d0, 0x5c71, 0x5c71, 0x615b, 0x615b, 0x65a5, 0x65a5, 0x6962, 0x6962, 0x6ca2,
    0x6ca2, 0x6f74, 0x6f74, 0x71e6, 0x71e6, 0x7404, 0x7404, 0x75d6, 0x75d6, 0x7768, 0x7768, 0x78c2, 0x78c2, 0x79ea,
    0x79ea, 0x7ae7, 0x7ae7, 0x7bbe, 0x7bbe, 0x7c75, 0x7c75, 0x7d0f, 0x7d0f, 0x7d91, 0x7d91, 0x7dfe, 0x7dfe, 0x7e5a,
    0x7e5a, 0x7ea6, 0x7ea6, 0x7ee6, 0x7ee6, 0x7f1a, 0x7f1a, 0x7f45, 0x7f45, 0x7f6b, 0x7f6b, 0x7f8d, 0x7f8d, 0x7faa,
    0x7faa, 0x7fc3, 0x7fc3, 0x7fd7, 0x7fd7, 0x7fe7, 0x7fe7, 0x7ff2, 0x7ff2, 0x7ffa, 0x7ffa, 0x7fff, 0x7fff,
];

/// State after a likely symbol.
const NEXT_LIKELY: [u8; 251] = [
    84, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
    32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60,
    61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 81, 82, 9, 86, 5, 88, 89,
    90, 91, 92, 93, 94, 95, 96, 97, 82, 99, 76, 101, 70, 103, 66, 105, 106, 107, 66, 109, 60, 111, 56, 69, 114, 65,
    116, 61, 118, 57, 120, 53, 122, 49, 124, 43, 72, 39, 60, 33, 56, 29, 52, 23, 48, 23, 42, 137, 38, 21, 140, 15, 142,
    9, 144, 141, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 70, 157, 66, 81, 62, 75, 58, 69, 54, 65, 50, 167,
    44, 65, 40, 59, 34, 55, 30, 175, 24, 177, 178, 179, 180, 181, 182, 183, 184, 69, 186, 59, 188, 55, 190, 51, 192,
    47, 194, 41, 196, 37, 198, 199, 72, 201, 62, 203, 58, 205, 54, 207, 50, 209, 46, 211, 40, 213, 36, 215, 30, 217,
    26, 219, 20, 71, 14, 61, 14, 57, 8, 53, 228, 49, 230, 45, 232, 39, 234, 35, 138, 29, 24, 25, 240, 19, 22, 13, 16,
    13, 10, 7, 244, 249, 10, 89, 230,
];

/// State after an unlikely symbol.
const NEXT_UNLIKELY: [u8; 251] = [
    145, 4, 3, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28,
    29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57,
    58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 85, 226, 6, 176, 143,
    138, 141, 112, 135, 104, 133, 100, 129, 98, 127, 72, 125, 102, 123, 60, 121, 110, 119, 108, 117, 54, 115, 48, 113,
    134, 59, 132, 55, 130, 51, 128, 47, 126, 41, 62, 37, 66, 31, 54, 25, 50, 131, 46, 17, 40, 15, 136, 7, 32, 139, 172,
    9, 170, 85, 168, 248, 166, 247, 164, 197, 162, 95, 160, 173, 158, 165, 156, 161, 60, 159, 56, 71, 52, 163, 48, 59,
    42, 171, 38, 169, 32, 53, 26, 47, 174, 193, 18, 191, 222, 189, 218, 187, 216, 185, 214, 61, 212, 53, 210, 49, 208,
    45, 206, 39, 204, 195, 202, 31, 200, 243, 64, 239, 56, 237, 52, 235, 48, 233, 44, 231, 38, 229, 34, 227, 28, 225,
    22, 223, 16, 221, 220, 63, 8, 55, 224, 51, 2, 47, 87, 43, 246, 37, 244, 33, 238, 27, 236, 21, 16, 15, 8, 241, 242,
    7, 10, 245, 2, 1, 83, 250, 2, 143, 246,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::SecurityLimits;

    /// `printf 'harbour log, harbour log' | bzz -e -` of DjVuLibre.
    const STREAM: &[u8] = &[
        0xff, 0xff, 0xe6, 0xff, 0x31, 0x87, 0x23, 0x5d, 0x26, 0x9a, 0xea, 0x96, 0x3b, 0x7a, 0x7, 0x4b, 0x49, 0xa6,
        0x9f, 0xfb, 0x43,
    ];
    const TEXT: &[u8] = b"harbour log, harbour log";
    /// `yes 'harbour log ' | tr -d '\n' | head -c 24000 | bzz -e10 -` of DjVuLibre: three blocks.
    const BLOCKS: &[u8] = &[
        0xff, 0xd7, 0xff, 0xff, 0x1b, 0xc3, 0x5f, 0x92, 0xa4, 0xd9, 0x16, 0xfc, 0x2c, 0x54, 0x6a, 0xc8, 0x3d, 0x96,
        0x51, 0x97, 0x0d, 0xbb, 0xa3, 0xe6, 0x2d, 0xf6, 0xf0, 0xa8, 0x42, 0x8d, 0x90, 0x71, 0xd7, 0x7d, 0xb5, 0xbd,
        0x9c, 0xdd, 0x66, 0x5f, 0xe5, 0x39, 0xd0, 0xd7, 0x2f, 0xbd, 0xb3, 0x65, 0x72, 0x8e, 0x4b, 0x0b, 0xcb, 0x2d,
        0x64, 0x76, 0xd4, 0xc7, 0x19, 0xbf, 0x11, 0x4b, 0xfd, 0x6d, 0xc1, 0xc6, 0x64, 0xa0, 0x80, 0xa8, 0x6b, 0x8b,
        0xc2, 0x2a, 0x4c, 0x4b, 0xcd, 0xe5, 0xe7, 0xd2, 0x2c, 0x0b, 0xe5, 0x4c, 0x16, 0xe1, 0xec, 0x64, 0x3a, 0x7f,
    ];

    fn budget(max_content_size: usize) -> SecurityBudget {
        SecurityBudget::from_limits(&SecurityLimits {
            max_content_size,
            ..Default::default()
        })
    }

    #[test]
    fn decodes_a_block_within_the_content_limit() {
        assert_eq!(decode(STREAM, &mut budget(TEXT.len())).unwrap().unwrap(), TEXT);
        assert!(matches!(
            decode(STREAM, &mut budget(TEXT.len() - 1)),
            Err(SecurityError::ContentTooLarge { .. })
        ));
    }

    #[test]
    fn rejects_truncated_and_foreign_input() {
        for input in [&STREAM[..STREAM.len() / 2], &[0; 64], b"plain text"] {
            assert!(decode(input, &mut budget(1 << 30)).unwrap().is_none(), "{input:?}");
        }
    }

    #[test]
    fn charges_the_output_of_every_block() {
        let text = b"harbour log ".repeat(2000);
        assert_eq!(decode(BLOCKS, &mut budget(text.len())).unwrap().unwrap(), text);
        assert!(matches!(
            decode(BLOCKS, &mut budget(text.len() - 1)),
            Err(SecurityError::ContentTooLarge { size, .. }) if size == text.len()
        ));
    }

    #[test]
    fn the_inverse_transform_is_charged_and_can_be_cancelled() {
        // The marker comes last, so the transform reads the block from its end to its start.
        let block = vec![b'a'; 2 * SYMBOLS_PER_STEP + 1];
        let marker = block.len() - 1;
        let run = |max_iterations| {
            let mut budget = SecurityBudget::from_limits(&SecurityLimits {
                max_iterations,
                ..Default::default()
            });
            append_inverse_transform(&block, marker, &mut Vec::new(), &mut budget)
        };
        // Three steps to count the block and two to write it.
        assert!(run(5).unwrap());
        assert!(matches!(run(4), Err(SecurityError::TooManyIterations { .. })));

        let token = crate::cancellation::CancellationToken::new();
        let mut budget = budget(1 << 20).with_cancel(Some(&token));
        token.cancel();
        let result = append_inverse_transform(&block, marker, &mut Vec::new(), &mut budget);
        assert!(matches!(result, Err(SecurityError::Cancelled)));
    }

    #[test]
    fn a_cancelled_extraction_stops_decoding() {
        let token = crate::cancellation::CancellationToken::new();
        token.cancel();
        let mut budget = budget(1 << 20).with_cancel(Some(&token));
        assert!(matches!(decode(STREAM, &mut budget), Err(SecurityError::Cancelled)));
    }
}
