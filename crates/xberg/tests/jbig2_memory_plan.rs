//! Measures what `hayro-jbig2` allocates against the memory plan that admits a JBIG2 decode.
//!
//! The plan reserves memory for what the decoder does not charge to its own budget. Each file here
//! stresses one such part. It is decoded with the smallest budget that it needs, and rejected with
//! smaller ones, and parsed when cut short, so the measured peaks show whether the reserve is large
//! enough.
//!
//! The binary has its own counting global allocator, so it runs as one test: other tests in the
//! same process would add their allocations to the measurement.
#![cfg(all(feature = "ocr", not(target_arch = "wasm32")))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use hayro_jbig2::{DecodeError, DecodeSettings, File, FormatError, PageBitmap};

#[path = "../src/extraction/image/jbig2_memory.rs"]
#[allow(dead_code)]
mod jbig2_memory;

use jbig2_memory::{Jbig2MemoryPlan, expansion_bytes};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grow(bytes: usize) {
    let live = LIVE.fetch_add(bytes, Ordering::SeqCst) + bytes;
    PEAK.fetch_max(live, Ordering::SeqCst);
}

// SAFETY: every method forwards to `System` with the caller's arguments unchanged and only counts
// the sizes, so the `GlobalAlloc` contract of `System` carries over. ~keep
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grow(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        grow(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::SeqCst);
    }

    // A moved block is live in both places while it is copied.
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        grow(new_size);
        let moved = unsafe { System.realloc(pointer, layout, new_size) };
        LIVE.fetch_sub(layout.size(), Ordering::SeqCst);
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The result of `work` and the most bytes it held at once.
fn measured<T>(work: impl FnOnce() -> T) -> (T, u64) {
    let before = LIVE.load(Ordering::SeqCst);
    PEAK.store(before, Ordering::SeqCst);
    let result = work();
    (result, (PEAK.load(Ordering::SeqCst) - before) as u64)
}

fn decode(bytes: &[u8], memory_limit: usize) -> Result<PageBitmap, DecodeError> {
    let settings = DecodeSettings {
        memory_limit: Some(memory_limit),
        ..DecodeSettings::default()
    };
    let file = File::new(bytes, &settings)?;
    file.page(0).ok_or(FormatError::MissingPageInfo)?.decode()
}

/// The smallest budget with which the first page decodes.
fn smallest_budget(bytes: &[u8]) -> usize {
    let (mut fails, mut decodes) = (0, 1 << 28);
    while decodes - fails > 1 {
        let middle = fails + (decodes - fails) / 2;
        match decode(bytes, middle) {
            Ok(_) => decodes = middle,
            Err(DecodeError::MemoryLimitExceeded) => fails = middle,
            Err(error) => panic!("the test file must decode: {error}"),
        }
    }
    decodes
}

const SEQUENTIAL: [u8; 13] = [0x97, 0x4A, 0x42, 0x32, 0x0D, 0x0A, 0x1A, 0x0A, 0x01, 0, 0, 0, 1];
const RANDOM_ACCESS: [u8; 13] = [0x97, 0x4A, 0x42, 0x32, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0, 0, 0, 1];

fn header(number: u32, kind: u8, references: &[u32], page: u8, length: usize) -> Vec<u8> {
    let mut bytes = number.to_be_bytes().to_vec();
    bytes.push(kind);
    if references.len() < 5 {
        bytes.push((references.len() as u8) << 5);
    } else {
        bytes.extend((0xE000_0000 | references.len() as u32).to_be_bytes());
        bytes.extend(vec![0; (references.len() + 1).div_ceil(8)]);
    }
    for reference in references {
        match number {
            0..=256 => bytes.push(*reference as u8),
            257..=65_536 => bytes.extend((*reference as u16).to_be_bytes()),
            _ => bytes.extend(reference.to_be_bytes()),
        }
    }
    bytes.push(page);
    bytes.extend((length as u32).to_be_bytes());
    bytes
}

fn segment(number: u32, kind: u8, references: &[u32], page: u8, data: &[u8]) -> Vec<u8> {
    [header(number, kind, references, page, data.len()), data.to_vec()].concat()
}

fn page_information(width: u32, height: u32) -> Vec<u8> {
    [&width.to_be_bytes()[..], &height.to_be_bytes(), &[0; 11]].concat()
}

const EXTENSION: u8 = 62;
const PAGE_INFORMATION: u8 = 48;

fn many_segments(segments: u32) -> Vec<u8> {
    let mut bytes = SEQUENTIAL.to_vec();
    bytes.extend(segment(0, PAGE_INFORMATION, &[], 1, &page_information(8, 8)));
    for number in 1..segments {
        bytes.extend(segment(number, EXTENSION, &[], 1, &[]));
    }
    bytes
}

fn many_segments_with_headers_first(segments: u32) -> Vec<u8> {
    let page = page_information(8, 8);
    let mut bytes = RANDOM_ACCESS.to_vec();
    bytes.extend(header(0, PAGE_INFORMATION, &[], 1, page.len()));
    for number in 1..segments {
        bytes.extend(header(number, EXTENSION, &[], 1, 0));
    }
    bytes.extend(header(segments, 51, &[], 0, 0));
    bytes.extend(page);
    bytes
}

fn many_pages(pages: u8) -> Vec<u8> {
    let mut bytes = SEQUENTIAL.to_vec();
    for page in 1..=pages {
        bytes.extend(segment(
            u32::from(page),
            PAGE_INFORMATION,
            &[],
            page,
            &page_information(8, 8),
        ));
    }
    bytes
}

fn many_references(references: usize) -> Vec<u8> {
    let mut bytes = SEQUENTIAL.to_vec();
    bytes.extend(segment(0, PAGE_INFORMATION, &[], 1, &page_information(8, 8)));
    bytes.extend(segment(1, EXTENSION, &vec![0; references], 1, &[]));
    bytes
}

/// A page, then a header that ends right after its references. The decoder ignores such a tail.
fn cut_off_references(references: usize) -> Vec<u8> {
    let mut bytes = many_references(references);
    // The page association and the data length.
    bytes.truncate(bytes.len() - 5);
    bytes
}

/// A Huffman-coded symbol dictionary with no new symbols that exports all `symbols` it refers to.
fn exporting_dictionary(symbols: u32) -> Vec<u8> {
    let mut data = vec![0x00, 0x01];
    data.extend(symbols.to_be_bytes());
    data.extend(0u32.to_be_bytes());
    // Table B.1: a run of zero is `0 0000`; a run from 65808 up is `111` and 32 bits, from 272 up
    // is `110` and 16 bits.
    let (code, width) = if symbols >= 65_808 {
        ((0b111 << 32) | u64::from(symbols - 65_808), 35)
    } else {
        ((0b110 << 16) | u64::from(symbols - 272), 19)
    };
    let aligned: u64 = code << (64 - 5 - width);
    data.extend(aligned.to_be_bytes());
    data
}

/// Dictionaries of a few bytes that each export the same symbols again, more at each step.
fn repeated_exports(two_lines: &[u8]) -> Vec<u8> {
    // The page's own dictionary is its first segment; 23 symbols.
    let length = 11 + u32::from_be_bytes(two_lines[20..24].try_into().unwrap()) as usize;
    let mut bytes = SEQUENTIAL.to_vec();
    bytes.extend(&two_lines[13..13 + length]);
    let mut symbols = 23;
    for (number, copies) in [(1, 40), (2, 40), (3, 28)] {
        symbols *= copies;
        let references = vec![number - 1; copies as usize];
        bytes.extend(segment(number, 0, &references, 1, &exporting_dictionary(symbols)));
    }
    for number in 4..12 {
        bytes.extend(segment(number, 0, &[3], 1, &exporting_dictionary(symbols)));
    }
    bytes.extend(segment(12, PAGE_INFORMATION, &[], 1, &page_information(8, 8)));
    bytes
}

/// A file that ends in the header of a segment without data. It has the lowest number and another
/// page, but the decoder drops it, so the first page stays the same.
fn with_header_without_data(mut bytes: Vec<u8>) -> Vec<u8> {
    bytes.extend(header(0, 0, &[], 2, 1_000));
    bytes
}

/// An empty dictionary that refers to a valid one many times. The decoder lists the symbols it
/// refers to before it reads the header that is not there.
fn empty_dictionary_with_many_symbols(two_lines: &[u8]) -> Vec<u8> {
    let length = 11 + u32::from_be_bytes(two_lines[20..24].try_into().unwrap()) as usize;
    let mut bytes = SEQUENTIAL.to_vec();
    bytes.extend(&two_lines[13..13 + length]);
    bytes.extend(segment(1, 0, &[0; 40], 1, &exporting_dictionary(23 * 40)));
    bytes.extend(segment(2, 0, &[1; 1_100], 1, &[]));
    bytes.extend(segment(3, PAGE_INFORMATION, &[], 1, &page_information(8, 8)));
    bytes
}

/// A custom Huffman table of `lines` lines, two bits each.
fn custom_table(lines: u32) -> Vec<u8> {
    let mut data = vec![0x00];
    data.extend(0u32.to_be_bytes());
    data.extend(lines.to_be_bytes());
    data.extend(vec![0; lines as usize / 4 + 1]);
    let mut bytes = SEQUENTIAL.to_vec();
    bytes.extend(segment(0, 53, &[], 1, &data));
    bytes.extend(segment(1, PAGE_INFORMATION, &[], 1, &page_information(8, 8)));
    bytes
}

/// One MMR line of alternating pixels: every pixel is a change.
fn alternating_mmr_line(width: u32) -> Vec<u8> {
    let bits = "001000111010".repeat(width as usize / 2);
    let mut data = [&width.to_be_bytes()[..], &1u32.to_be_bytes(), &[0; 9], &[0x01]].concat();
    data.extend(
        bits.as_bytes()
            .chunks(8)
            .map(|byte| byte.iter().fold(0, |value, bit| value << 1 | (bit - b'0'))),
    );
    let mut bytes = SEQUENTIAL.to_vec();
    bytes.extend(segment(0, PAGE_INFORMATION, &[], 1, &page_information(width, 1)));
    bytes.extend(segment(1, 38, &[], 1, &data));
    bytes
}

/// A dictionary of patterns of one pixel each, so that a few bytes declare many of them.
fn many_patterns(patterns: u32) -> Vec<u8> {
    let data = [&[0x00, 1, 1][..], &(patterns - 1).to_be_bytes(), &[0x55; 64]].concat();
    let mut bytes = SEQUENTIAL.to_vec();
    bytes.extend(segment(0, PAGE_INFORMATION, &[], 1, &page_information(8, 8)));
    bytes.extend(segment(1, 16, &[], 1, &data));
    bytes
}

#[test]
fn the_plan_covers_what_the_decoder_allocates() {
    let two_lines = include_bytes!("fixtures/jbig2/two-lines.jb2").as_slice();
    let files = [
        ("two lines", two_lines.to_vec()),
        ("two pages", include_bytes!("fixtures/jbig2/two-pages.jb2").to_vec()),
        ("one segment", many_segments(1)),
        ("many segments", many_segments(60_000)),
        ("headers first", many_segments_with_headers_first(60_000)),
        ("many pages", many_pages(255)),
        ("many references", many_references(1_000_000)),
        ("cut-off references", cut_off_references(1_000_000)),
        ("repeated exports", repeated_exports(two_lines)),
        (
            "header without data",
            with_header_without_data(repeated_exports(two_lines)),
        ),
        ("custom table", custom_table(200_000)),
        ("alternating MMR line", alternating_mmr_line(200_000)),
        ("many patterns", many_patterns(1_000_000)),
    ];
    let mut failures = Vec::new();
    for (name, bytes) in &files {
        let (plan, planning) = measured(|| Jbig2MemoryPlan::for_first_page(bytes));
        assert_eq!(planning, 0, "{name}: planning must not allocate");

        let (file, parser) = measured(|| File::new(bytes, &DecodeSettings::default()));
        drop(file.unwrap_or_else(|error| panic!("{name}: {error}")));
        let budget = smallest_budget(bytes);
        let (page, decoding) = measured(|| decode(bytes, budget));
        let page = page.unwrap_or_else(|error| panic!("{name}: {error}"));
        let planned = plan.fixed_bytes(0) + plan.charged_budgets * budget as u64;
        if parser > plan.parser_bytes || decoding > planned {
            failures.push(format!(
                "{name}: parser {parser} of {}, decoding {decoding} of {planned}",
                plan.parser_bytes
            ));
        }

        // The parser allocates before it finds that a file is cut off. ~keep
        let ends = (1..=16).chain((1..16).map(|part| bytes.len() * part / 16));
        for cut in ends.map(|end| &bytes[..bytes.len().saturating_sub(end)]) {
            let planned = Jbig2MemoryPlan::for_first_page(cut).parser_bytes;
            let (_, parser) = measured(|| File::new(cut, &DecodeSettings::default()).map(drop));
            if parser > planned {
                failures.push(format!("{name}: cut to {}, parser {parser} of {planned}", cut.len()));
            }
        }

        // The decoder may reserve memory before it finds that the budget is too small. ~keep
        let too_small = std::iter::successors(Some(budget - 1), |budget| (*budget > 0).then_some(budget / 2));
        for budget in too_small {
            let (result, rejecting) = measured(|| decode(bytes, budget).map(drop));
            assert!(matches!(result, Err(DecodeError::MemoryLimitExceeded)), "{name}");
            let planned = plan.fixed_bytes(0) + plan.charged_budgets * budget as u64;
            if rejecting > planned {
                failures.push(format!("{name}: rejecting at {budget} took {rejecting} of {planned}"));
            }
        }

        let packed = LIVE.load(Ordering::SeqCst);
        let (gray, expanding) = measured(|| page.data_u8().expect("grayscale pixels"));
        let (width, height) = (page.width(), page.height());
        assert_eq!(gray.len() as u64, u64::from(width) * u64::from(height), "{name}");
        assert_eq!(expanding, gray.len() as u64, "{name}: only the grayscale page is added");
        drop(gray);
        drop(page);
        let packed = (packed - LIVE.load(Ordering::SeqCst)) as u64;
        assert_eq!(
            expansion_bytes(width, height, 0),
            Some(packed + expanding),
            "{name}: the packed page stays live beside the grayscale page"
        );
    }

    // This dictionary cannot be read, whatever the budget is. ~keep
    let bytes = empty_dictionary_with_many_symbols(two_lines);
    let budget = 1 << 20;
    let plan = Jbig2MemoryPlan::for_first_page(&bytes);
    let planned = plan.fixed_bytes(0) + plan.charged_budgets * budget as u64;
    let (result, failing) = measured(|| decode(&bytes, budget).map(drop));
    assert!(matches!(result, Err(DecodeError::Parse(_))), "{result:?}");
    if failing > planned {
        failures.push(format!("empty dictionary: failing took {failing} of {planned}"));
    }
    assert!(
        failures.is_empty(),
        "the decoder allocated more than planned: {failures:#?}"
    );
}
