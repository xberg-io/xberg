//! Words printed on a photo or a faded scan that only a second OCR read finds (#5204).
//!
//! A photo whose second, enlarged OCR read holds the printed words beside marks misread from the
//! background must not fall back to the first read, which holds next to none of them. An unevenly lit
//! photo takes the words of a read with its background normalized, and a Japanese scan takes the clearer read.
#![cfg(all(
    feature = "ocr",
    feature = "bundle-tessdata-eng",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

mod helpers;

use helpers::{extract_bytes_document_blocking, get_test_file_path};
use sha2::{Digest, Sha256};
use xberg::{ExtractionConfig, OcrConfig, OcrElementConfig};

/// Photos without a resolution, the digest of each, and words printed on them that only a second read
/// holds, save the `45,455` of the last, which only its first read holds. The first is TextOCR
/// `76f940b2603a49e7`, the receipts are from CORD; all are CC-BY-4.0.
const PHOTOS: [(&str, &str, &[&str]); 3] = [
    (
        "images/textocr_scene_02.jpg",
        "27c84ed9d5405d6b90890d5a9f8dce93e875d94661a87cac0f811865905df954",
        &["ORGANIC", "FAIR", "TRADE", "DARK", "CHOCOLATE"],
    ),
    (
        "images/cord_receipt_16.jpg",
        "57566da33adb2f2eb9d10f73627681a743e9acc1b026415df2b2068b07b3a965",
        &["TOTAL", "CASH"],
    ),
    (
        "images/cord_receipt_09.jpg",
        "00e563de71c34ea43bf673253692848e04a7c3ffc1605b4f35b5eaf2482c2706",
        &["45,455", "BLACK", "SAKURA", "COOKIE", "Rounding", "Payment"],
    ),
];

/// A missing photo fails the test instead of skipping it: without them there is no check at all.
fn photo(path: &str, sha256: &str) -> Vec<u8> {
    let bytes = std::fs::read(get_test_file_path(path)).unwrap_or_else(|error| {
        panic!("{path}: {error}; run `python3 scripts/fetch_corpus.py --include '{path}'` in test_documents")
    });
    assert_eq!(hex::encode(Sha256::digest(&bytes)), sha256, "{path}");
    bytes
}

#[test]
fn printed_words_of_a_photo_survive_noise_in_the_second_read() {
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };
    let mut missing = Vec::new();
    for (path, sha256, words) in PHOTOS {
        let content = extract_bytes_document_blocking(&photo(path, sha256), "image/jpeg", &config)
            .unwrap_or_else(|error| panic!("{path}: {error}"))
            .content;
        let lost: Vec<_> = words
            .iter()
            .filter(|word| !content.split_whitespace().any(|read| read == **word))
            .collect();
        if !lost.is_empty() {
            missing.push(format!("{path}: {lost:?} missing from {content:?}"));
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}

#[test]
fn a_confidence_filter_on_the_elements_does_not_change_the_text_of_a_photo() {
    const MIN_CONFIDENCE: f64 = 0.8;
    let (path, sha256, _) = PHOTOS[2];
    let read = |element_config| {
        let config = ExtractionConfig {
            use_cache: false,
            ocr: Some(OcrConfig {
                element_config,
                ..Default::default()
            }),
            ..Default::default()
        };
        extract_bytes_document_blocking(&photo(path, sha256), "image/jpeg", &config)
            .unwrap_or_else(|error| panic!("{path}: {error}"))
    };
    let filtered = read(Some(OcrElementConfig {
        include_elements: true,
        min_confidence: MIN_CONFIDENCE,
        ..Default::default()
    }));
    assert_eq!(filtered.content, read(None).content);
    assert!(!filtered.ocr_elements.is_empty());
    for element in &filtered.ocr_elements {
        assert!(element.confidence.recognition >= MIN_CONFIDENCE, "{element:?}");
    }
}

/// Public-domain pages of the National Diet Library, the language the caller names, and phrases that only
/// the clearer read holds with Debian's `jpn_vert` model. They are read with the `tessdata_best` model this
/// repository pins, too. The issue reports those of the first page as lost.
const JAPANESE_PAGES: [(&str, &str, Option<&str>, &[&str]); 2] = [
    (
        "images/ndl_meiji_vertical_04.jpg",
        "195f9a8f6630227cd98cea1a79cc0b60c3ef74b4c54d8f066b9245adb446f328",
        None,
        &[
            "\u{3053}\u{308C}\u{3068}\u{540C}\u{6642}\u{306B}\u{3001}",
            "\u{8457}\u{4F5C}\u{5BB6}\u{306F}\u{3001}",
            "\u{8B1B}\u{8AC7}\u{672C}",
        ],
    ),
    (
        "images/ndl_meiji_vertical_01.jpg",
        "94e6cf1b5beb9219c17d0a161dbd064e454c6deb823b1db14207ab063be3a155",
        Some("jpn_vert"),
        &[
            "\u{7D66}\u{6599}\u{6708}\u{984D}\u{4E09}\u{5206}\u{4E00}",
            "\u{660E}\u{6CBB}\u{4E8C}\u{5341}\u{4E5D}\u{5E74}",
        ],
    ),
];

/// The `jpn_vert` model of `tessdata_best` that this repository pins.
const PINNED_JPN_VERT: &str = "1258be6eb2a9851f18043234ad18cca13ed32690bfff62b335c898bbea371548";

/// One page read with the default language, and the fewest correct characters it may have.
struct PageFloor {
    image: &'static str,
    sha256: &'static str,
    truth: &'static str,
    /// With the pinned model. The first reads have 81 and 459 correct characters, and the second reads,
    /// which hold a few more clear ones, only 70 and 439.
    pinned: usize,
    /// With Debian's model. Page 5 has 72 in both reads, page 15 has 457 in the first and 487 in the second.
    debian: usize,
}

const PAGE_FLOORS: [PageFloor; 2] = [
    PageFloor {
        image: "images/ndl_meiji_vertical_05.jpg",
        sha256: "0fe6353204e4ee5ca6d93cfe90cce51b95c94e4ce9c0a0e06f2dd33e0d2635f3",
        truth: "ground_truth/jpg/ndl_meiji_vertical_05.txt",
        pinned: 78,
        debian: 69,
    },
    PageFloor {
        image: "images/ndl_meiji_vertical_15.jpg",
        sha256: "17fb6d33579ac307e4a694731bec96576c391a349faf098fb9e315226226b629",
        truth: "ground_truth/jpg/ndl_meiji_vertical_15.txt",
        pinned: 450,
        debian: 475,
    },
];

/// The `jpn_vert` model that the engine finds, or `None` after saying that the test is skipped.
fn vertical_japanese_model() -> Option<std::path::PathBuf> {
    let installed = [
        std::env::var_os("TESSDATA_PREFIX").map(Into::into),
        Some("/opt/homebrew/share/tessdata".into()),
        Some("/usr/local/share/tessdata".into()),
        Some("/usr/share/tesseract-ocr/5/tessdata".into()),
        Some("/usr/share/tessdata".into()),
    ]
    .into_iter()
    .flatten()
    .map(|dir: std::path::PathBuf| dir.join("jpn_vert.traineddata"))
    .find(|model| model.is_file());
    if installed.is_none() {
        helpers::require_or_skip("XBERG_REQUIRE_TESSDATA", "jpn_vert.traineddata");
    }
    installed
}

/// How many letters and digits of `truth` the read holds, each counted as often as both have it.
fn correct_characters(read: &str, truth: &str) -> usize {
    let mut left = std::collections::HashMap::new();
    for character in truth.chars().filter(|character| character.is_alphanumeric()) {
        *left.entry(character).or_insert(0_usize) += 1;
    }
    read.chars()
        .filter(|character| {
            left.get_mut(character)
                .filter(|count| **count > 0)
                .map(|count| *count -= 1)
                .is_some()
        })
        .count()
}

#[test]
fn a_japanese_scan_keeps_the_correct_characters_of_its_first_read() {
    let Some(model) = vertical_japanese_model() else {
        return;
    };
    let pinned = hex::encode(Sha256::digest(std::fs::read(&model).unwrap())) == PINNED_JPN_VERT;
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let mut short = Vec::new();
    for page in PAGE_FLOORS {
        let truth = std::fs::read_to_string(get_test_file_path(page.truth))
            .unwrap_or_else(|error| panic!("{}: {error}", page.truth));
        let content = extract_bytes_document_blocking(&photo(page.image, page.sha256), "image/jpeg", &config)
            .unwrap_or_else(|error| panic!("{}: {error}", page.image))
            .content;
        let correct = correct_characters(&content, &truth);
        let floor = if pinned { page.pinned } else { page.debian };
        if correct < floor {
            short.push(format!(
                "{}: {correct} correct characters, fewer than {floor}",
                page.image
            ));
        }
    }
    assert!(short.is_empty(), "{}", short.join("\n"));
}

#[test]
fn a_japanese_scan_takes_the_clearer_of_two_reads() {
    if vertical_japanese_model().is_none() {
        return;
    }
    for (path, sha256, language, phrases) in JAPANESE_PAGES {
        let config = ExtractionConfig {
            use_cache: false,
            ocr: language.map(|language| OcrConfig {
                language: vec![language.to_owned()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let content = extract_bytes_document_blocking(&photo(path, sha256), "image/jpeg", &config)
            .unwrap_or_else(|error| panic!("{path}: {error}"))
            .content;
        for phrase in phrases {
            assert!(content.contains(phrase), "{phrase} missing from {content}");
        }
    }
}
