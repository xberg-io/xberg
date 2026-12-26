#![cfg(all(feature = "ocr", feature = "tokio-runtime"))]

//! #3587: with the default OCR language (`eng`) the script retry read no Japanese on Meiji
//! vertical pages, leaving the first read's Latin noise. The sparse gate now tolerates the merged
//! glyph boxes of a dense column field, a page without confident lines is admitted on its confident
//! characters, and a stray first-read fragment inside the columns no longer refuses the read.
//!
//! Character error rate = Levenshtein(whitespace removed) / ground-truth characters.

mod helpers;

use helpers::{extract_bytes_document_blocking, get_test_file_path, skip_if_missing};
use xberg::TesseractConfig;
use xberg::core::config::{ExtractionConfig, OcrConfig};

/// The issue's nine pages plus the pages the retry already read, and the seven #3586 control pages
/// that `max_content_size` used to refuse. Each bound sits about 0.1 above the rate measured with
/// the fix (Tesseract 5.5.5, Homebrew tesseract-lang models, macOS arm64); measured inside the
/// parentheses. Before the fix, 01, 05, 08, 10 and 17 read at 1.0-2.6 with no Japanese at all.
const PAGES: [(u32, f64, &str); 20] = [
    (1, 0.84, "0.735"),
    (2, 0.64, "0.536"),
    (3, 0.86, "0.758"),
    (4, 0.33, "0.224"),
    (5, 0.99, "0.893"),
    (6, 0.87, "0.767"),
    (7, 1.03, "0.931"),
    (8, 1.02, "0.917"),
    (9, 0.81, "0.711"),
    (10, 1.33, "1.233"),
    (11, 0.90, "0.797"),
    (12, 0.88, "0.782"),
    (13, 0.65, "0.549"),
    (14, 0.76, "0.660"),
    (15, 0.76, "0.657"),
    (16, 0.66, "0.559"),
    (17, 0.92, "0.821"),
    (18, 0.43, "0.331"),
    (19, 0.64, "0.542"),
    (20, 0.48, "0.379"),
];

/// Pages whose read differs between platforms beyond the 0.1 margin. Tesseract 5.5.5, the
/// `jpn_vert.traineddata` bytes and the first read are identical on both, but the vertical retry
/// segments page 6 differently on Linux (751 retry words against 529 on macOS), deterministically
/// per build. Linux measures 0.935 on arm64 and 0.940 on x86-64; the bound stays below 1.0, where
/// the reads this test guards against sat (no Japanese at all), and the page must still read Japanese.
const LINUX_PAGE_BOUNDS: [(u32, f64); 1] = [(6, 0.99)];

/// The pages the issue names as producing no Japanese with the default language.
const ISSUE_PAGES: [u32; 9] = [1, 5, 7, 8, 10, 11, 13, 14, 17];

/// Pages where the default read must stay close to the explicit `jpn_vert` read, each with how much
/// worse than it the default may read. On 13 the default is better (0.549 against 0.604); on 17 it
/// is 0.12 worse (0.821 against 0.701) because the retry reads the first read's thresholded image.
/// Each bound sits 0.10 above the measured difference, so a read that stops retrying at all (CER
/// around 1.0-2.6) fails.
const EXPLICIT_PAGES: [(u32, f64); 2] = [(13, 0.05), (17, 0.22)];

/// Pages where the default read must recover, in order, nearly as much of the ground truth as the
/// explicit `jpn_vert` read does, each with how much less it may recover. The error rate cannot bind
/// page 6 on Linux: Latin noise around the text puts a good read at 0.940, while a read holding only
/// the first 2 percent of the ground truth rates 0.981. Measured default/explicit recovery: 0.33/0.42
/// on macOS arm64, 0.42/0.46 on Linux x86-64. The bound is the larger difference plus 0.10.
const RECOVERY_PAGES: [(u32, f64); 1] = [(6, 0.20)];

fn installed_vertical_japanese() -> Option<std::path::PathBuf> {
    std::env::var_os("TESSDATA_PREFIX")
        .map(std::path::PathBuf::from)
        .into_iter()
        .chain(
            [
                "/opt/homebrew/share/tessdata",
                "/usr/local/share/tessdata",
                "/usr/share/tesseract-ocr/5/tessdata",
                "/usr/share/tessdata",
            ]
            .map(Into::into),
        )
        .find(|dir| dir.join("jpn_vert.traineddata").is_file())
}

fn stripped(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

fn is_japanese(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{3096}' | '\u{30a1}'..='\u{30fa}')
        || ('\u{4E00}'..='\u{9FFF}').contains(&c)
        || ('\u{3400}'..='\u{4DBF}').contains(&c)
}

fn character_error_rate(read: &str, expected: &str) -> f64 {
    strsim::levenshtein(read, expected) as f64 / expected.chars().count() as f64
}

/// Share of `expected`'s characters that `read` holds in the same order (longest common
/// subsequence over the expected length). Noise between those characters does not lower it.
fn recovered_fraction(read: &str, expected: &str) -> f64 {
    let expected: Vec<char> = expected.chars().collect();
    let mut row = vec![0_usize; expected.len() + 1];
    for read_char in read.chars() {
        let mut diagonal = 0;
        for (index, expected_char) in expected.iter().enumerate() {
            let above = row[index + 1];
            row[index + 1] = if read_char == *expected_char {
                diagonal + 1
            } else {
                above.max(row[index])
            };
            diagonal = above;
        }
    }
    row[expected.len()] as f64 / expected.len() as f64
}

#[test]
fn recovered_fraction_counts_only_characters_read_in_order() {
    assert_eq!(recovered_fraction("xxaxxbxx", "abcd"), 0.5);
    assert_eq!(recovered_fraction("dcba", "abcd"), 0.25);
    assert_eq!(recovered_fraction("aaaa", "abcd"), 0.25);
    assert_eq!(recovered_fraction("", "abcd"), 0.0);
}

#[test]
#[allow(clippy::print_stderr)]
fn meiji_vertical_pages_read_japanese_with_the_default_language() {
    let Some(tessdata) = installed_vertical_japanese() else {
        helpers::require_or_skip("XBERG_REQUIRE_TESSDATA", "jpn_vert.traineddata");
        return;
    };
    let default = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let explicit = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            language: vec!["jpn_vert".to_string()],
            tessdata_path: Some(tessdata),
            // The vertical columns otherwise come back as a reconstructed table grid. ~keep
            tesseract_config: Some(TesseractConfig {
                psm: Some(5),
                enable_table_detection: false,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut read_pages = 0;
    for (page, bound, measured) in PAGES {
        let image = format!("images/ndl_meiji_vertical_{page:02}.jpg");
        let truth = format!("ground_truth/jpg/ndl_meiji_vertical_{page:02}.txt");
        if skip_if_missing(&image) || skip_if_missing(&truth) {
            continue;
        }
        let bytes = std::fs::read(get_test_file_path(&image)).unwrap();
        let expected = stripped(&std::fs::read_to_string(get_test_file_path(&truth)).unwrap());
        let read = stripped(
            &extract_bytes_document_blocking(&bytes, "image/jpeg", &default)
                .unwrap_or_else(|error| panic!("{image}: {error}"))
                .content,
        );
        let bound = LINUX_PAGE_BOUNDS
            .iter()
            .find(|(linux_page, _)| cfg!(target_os = "linux") && *linux_page == page)
            .map_or(bound, |(_, linux_bound)| *linux_bound);
        let rate = character_error_rate(&read, &expected);
        eprintln!("{image}: CER {rate:.3} (measured {measured}, bound {bound})");
        assert!(rate <= bound, "{image}: CER {rate:.3} above {bound}");
        if ISSUE_PAGES.contains(&page) || LINUX_PAGE_BOUNDS.iter().any(|(linux_page, _)| *linux_page == page) {
            assert!(
                read.chars().any(is_japanese),
                "{image}: the default read must contain Japanese, got {:?}",
                read.chars().take(60).collect::<String>()
            );
        }
        let margin = EXPLICIT_PAGES.iter().find(|(explicit_page, _)| *explicit_page == page);
        let recovery = RECOVERY_PAGES.iter().find(|(recovery_page, _)| *recovery_page == page);
        if margin.is_some() || recovery.is_some() {
            let explicit_read = stripped(
                &extract_bytes_document_blocking(&bytes, "image/jpeg", &explicit)
                    .unwrap_or_else(|error| panic!("{image}: {error}"))
                    .content,
            );
            if let Some((_, margin)) = margin {
                let explicit_rate = character_error_rate(&explicit_read, &expected);
                let above = rate - explicit_rate;
                eprintln!("{image}: explicit jpn_vert CER {explicit_rate:.3}, default {above:+.3} above it");
                assert!(
                    above <= *margin,
                    "{image}: default CER {rate:.3} is {above:.3} above explicit jpn_vert {explicit_rate:.3}, \
                     bound {margin:.2} (measured 0.549/0.604 on 13, 0.821/0.701 on 17)"
                );
            }
            if let Some((_, margin)) = recovery {
                let recovered = recovered_fraction(&read, &expected);
                let explicit_recovered = recovered_fraction(&explicit_read, &expected);
                eprintln!("{image}: recovered {recovered:.3}, explicit jpn_vert {explicit_recovered:.3}");
                assert!(
                    explicit_recovered - recovered <= *margin,
                    "{image}: default read recovers {recovered:.3} of the ground truth, more than {margin:.2} \
                     below the {explicit_recovered:.3} of explicit jpn_vert"
                );
            }
        }
        read_pages += 1;
    }
    if read_pages < PAGES.len() {
        eprintln!("skipped: read {read_pages} of {} pages", PAGES.len());
    }
}
