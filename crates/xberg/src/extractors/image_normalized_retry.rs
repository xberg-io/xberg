//! Re-read an image that the first read is unsure of, with its background normalized.
//!
//! The first read separates ink from paper with one global threshold. That cannot suit a photo whose
//! paper is bright on one side and shaded on the other, and it breaks the fine strokes of Japanese and
//! Chinese characters on a faded scan. Normalizing the background first keeps both.
//!
//! Neither read holds every word of the other. A photo gains the words only the second read finds, and every
//! word of its first read keeps its spelling and its place in the reading order. Japanese and Chinese lines
//! have no word boxes to match, so there the read with more clear characters is taken whole.

use super::image_split_line_retry::same_orientation;
use super::image_unbinarized_retry::{self, MergeMode};
use super::ocr_page::OcrPage;
use super::usable_word_confidences;
use crate::cancellation::{CancellationToken, check_cancelled};
use crate::core::config::OcrConfig;
use crate::ocr::tesseract_backend::TesseractBackend;
use crate::plugins::{OcrPageRead, OcrRaster};
use crate::security::SecurityLimits;
use crate::types::{ExtractedDocument, ImagePreprocessingConfig, OcrElement, OcrElementLevel};
use image::imageops;
use std::sync::Arc;

/// Longer side, in pixels, the photo is read at. Receipt photos of 600 to 3300 pixels all read best
/// near this size.
const READ_SIDE: u32 = 2300;
/// Largest enlargement: beyond it there is no detail left to read.
const MAX_ENLARGEMENT: u32 = 4;
/// Longer side of the reduced copy the lighting is measured on.
const PROBE_SIDE: u32 = 640;
/// Side of the squares whose brightest pixel stands for the paper or wall behind the text.
const PROBE_BLOCK: u32 = 32;
/// Percentage of the squares left out at each end, so one lamp or one dark corner decides nothing.
const PROBE_TAIL_PERCENT: usize = 5;
/// How much darker the dark squares are than the bright ones, in percent, for the lighting to count as
/// uneven. Corpus scans and screenshots stay at 12 or below; photos of receipts start at 16.
const MIN_UNEVENNESS_PERCENT: u32 = 15;
/// A photo with more words than this is a page of text that the first read holds already: the corpus photos
/// that gain have about 170 words at most, and a printed page of 214 gains none.
const MAX_PHOTO_WORDS: usize = 200;
/// Confidence below which a word of the first read counts as unsure.
const UNSURE_WORD: f64 = 0.50;
/// The first read needs help when at least one word in this many is unsure.
const WORDS_PER_UNSURE_WORD: usize = 10;
/// Confidence from which a word counts as read. The second read of a photo also brings out the grain of its
/// background, so nothing below it is added.
const CLEAR_WORD: f64 = 0.80;
/// How many more clear characters the second read of a Japanese or Chinese page needs, in percent. It must not
/// have fewer characters from [`UNSURE_WORD`] up either: where it does, its few more clear ones stand
/// for many that got worse. Of 20 vertical corpus pages, each read with two sets of models, the second reads
/// that pass both gained up to 118 correct characters, and one of them lost a single one.
const MIN_CLEARER_PERCENT: usize = 2;

pub(super) async fn retry(
    backend: Option<&TesseractBackend>,
    page: OcrPage,
    (original, effective): (&OcrConfig, &OcrConfig),
    cancel: Option<&CancellationToken>,
    primary: ExtractedDocument,
) -> crate::Result<ExtractedDocument> {
    let Some(backend) = backend.filter(|_| reads_unsurely(&primary)) else {
        return Ok(primary);
    };
    check_cancelled(cancel)?;
    let mut config = second_read_config(effective);
    if is_mostly_unspaced(&primary.content) {
        if !effective.admit_optional_read() {
            return Ok(primary);
        }
        // The size of a scan without a stated resolution is a guess, so it may shrink to fit the limits. ~keep
        let read = match page {
            OcrPage::Encoded(bytes) => backend.process_image_with_dpi_policy(bytes, &config, true).await,
            OcrPage::Raster(raster) => backend.process_raster_with_dpi_policy(raster, &config, true).await,
        };
        return conclude(cancel, primary, read, select_clearer);
    }
    if !takes_added_words(original, &primary) {
        return Ok(primary);
    }
    let raster = prepare(page, effective.security_limits.clone().unwrap_or_default()).await;
    check_cancelled(cancel)?;
    let Some(raster) = raster else {
        return Ok(primary);
    };
    if !effective.admit_optional_read() {
        return Ok(primary);
    }
    // The photo is enlarged already; without a resolution the engine would enlarge it again. ~keep
    config.call_context.source_dpi = config
        .preprocessing
        .as_ref()
        .map(|preprocessing| f64::from(preprocessing.target_dpi));
    let read = backend.process_raster_read(raster, &config).await;
    conclude(cancel, primary, read, add_clear_words)
}

/// The second read's configuration: the caller's read settings with a contrast stretch and no binarization, and
/// with the words that the two reads are compared by.
fn second_read_config(effective: &OcrConfig) -> OcrConfig {
    let mut config = effective.clone();
    config.tesseract_config.get_or_insert_default();
    config.preprocessing = Some(ImagePreprocessingConfig {
        binarization_method: "none".to_owned(),
        deskew: false,
        contrast_enhance: true,
        ..Default::default()
    });
    let elements = config.element_config.get_or_insert_default();
    elements.include_elements = true;
    elements.min_level = OcrElementLevel::Word;
    config.call_context.automatic_segmentation_retry = false;
    config
}

/// A caller that chose its own preprocessing or page segmentation gets exactly that, and a TIFF's frames
/// are told apart by their place in the first read's text.
pub(super) fn is_eligible(plugins: &crate::plugins::set::PluginSet, original: &OcrConfig, mime_type: &str) -> bool {
    let tesseract = original.tesseract_config.as_ref();
    crate::plugins::registry::uses_stock_tesseract_profile(plugins, &original.backend)
        && original.preprocessing.is_none()
        && tesseract.is_none_or(|tesseract| tesseract.psm.is_none())
        && !mime_type.eq_ignore_ascii_case("image/tiff")
}

/// Have the engine return the words the caller's own confidence filter would drop, since they tell whether
/// the read is unsure. The filter still applies to the elements the caller gets.
pub(super) fn capture_unsure_words(effective: &mut OcrConfig) {
    if let Some(elements) = effective.element_config.as_mut() {
        elements.min_confidence = 0.0;
    }
}

/// Whether words can be added to the lines of this photo. A line that gains a word is put together from
/// left to right, which vertical text is not read in and which would turn a Hebrew or Arabic line around.
/// The rows of raw hOCR and TSV output have no lines of text to add to.
fn takes_added_words(original: &OcrConfig, primary: &ExtractedDocument) -> bool {
    let tesseract = original.tesseract_config.as_ref();
    tesseract.is_none_or(|tesseract| matches!(tesseract.output_format.as_str(), "markdown" | "text"))
        && usable_word_confidences(primary).len() <= MAX_PHOTO_WORDS
        && !super::has_vertical_tesseract_language(original)
        && !primary.content.chars().any(super::is_strong_rtl_letter)
}

fn reads_unsurely(primary: &ExtractedDocument) -> bool {
    let words = usable_word_confidences(primary);
    let unsure = words.iter().filter(|confidence| **confidence < UNSURE_WORD).count();
    !words.is_empty() && unsure * WORDS_PER_UNSURE_WORD >= words.len()
}

/// Whether most letters are Japanese or Chinese, which print no spaces between words.
fn is_mostly_unspaced(text: &str) -> bool {
    let (mut unspaced, mut letters) = (0_usize, 0_usize);
    for character in text.chars().filter(|character| character.is_alphabetic()) {
        letters += 1;
        unspaced += usize::from(matches!(
            character,
            '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}'
        ));
    }
    unspaced * 2 > letters
}

/// Combine the two reads, or keep the first one when the second failed.
fn conclude<R>(
    cancel: Option<&CancellationToken>,
    mut primary: ExtractedDocument,
    read: crate::Result<R>,
    combine: impl FnOnce(ExtractedDocument, R) -> ExtractedDocument,
) -> crate::Result<ExtractedDocument> {
    check_cancelled(cancel)?;
    match read {
        Ok(read) => Ok(combine(primary, read)),
        Err(error @ crate::XbergError::Cancelled) => Err(error),
        Err(error) => {
            tracing::warn!(%error, "Background-normalized OCR re-read failed; kept the first read");
            super::optional_read_failed(&mut primary.processing_warnings, "normalized background", &error);
            Ok(primary)
        }
    }
}

/// How many letters and digits stand in words of at least this confidence.
fn characters_read_from(confidence: f64, read: &ExtractedDocument) -> usize {
    read.ocr_elements
        .iter()
        .filter(|element| element.level == OcrElementLevel::Word && element.confidence.recognition >= confidence)
        .map(|element| {
            element
                .text
                .chars()
                .filter(|character| character.is_alphanumeric())
                .count()
        })
        .sum()
}

fn is_clear_word(element: &OcrElement) -> bool {
    element.level == OcrElementLevel::Word && element.confidence.recognition >= CLEAR_WORD
}

fn select_clearer(primary: ExtractedDocument, mut candidate: ExtractedDocument) -> ExtractedDocument {
    let count = |confidence| {
        (
            characters_read_from(confidence, &primary),
            characters_read_from(confidence, &candidate),
        )
    };
    let (before, after) = count(CLEAR_WORD);
    let (not_unsure_before, not_unsure_after) = count(UNSURE_WORD);
    if !same_orientation(&primary, &candidate)
        || after * 100 <= before * (100 + MIN_CLEARER_PERCENT)
        || not_unsure_after < not_unsure_before
    {
        return primary;
    }
    tracing::debug!(before, after, "Took the background-normalized read of the page");
    super::merge_primary_warnings_into_selected(&primary, &mut candidate);
    candidate
}

fn add_clear_words(mut primary: ExtractedDocument, read: OcrPageRead) -> ExtractedDocument {
    let mut candidate = read.document;
    candidate
        .ocr_elements
        .retain(|element| element.level != OcrElementLevel::Word || is_clear_word(element));
    if same_orientation(&primary, &candidate)
        && !candidate.content.chars().any(super::is_strong_rtl_letter)
        && image_unbinarized_retry::merge(&mut primary, &candidate, read.processed_size, false, MergeMode::AddOnly)
    {
        tracing::debug!("Added words read only with the photo's background normalized");
        for warning in candidate.processing_warnings {
            crate::core::diagnostics::push_warning_deduped(&mut primary.processing_warnings, warning);
        }
    }
    primary
}

/// The photo at the size it is read at, or `None` when its lighting is even or the work does not fit the
/// limits.
async fn prepare(page: OcrPage, limits: SecurityLimits) -> Option<Arc<OcrRaster>> {
    let work = move || {
        let budget = limits.max_content_size;
        match &page {
            OcrPage::Encoded(bytes) => {
                let rgb = crate::extraction::image_decode::decode_standard_rgb8_with_security_limits(bytes, &limits);
                let rgb = rgb.ok()?;
                resized_if_unevenly_lit(rgb.as_raw(), rgb.dimensions(), budget)
            }
            OcrPage::Raster(raster) => resized_if_unevenly_lit(raster.rgb(), (raster.width(), raster.height()), budget),
        }
    };
    #[cfg(feature = "tokio-runtime")]
    if tokio::runtime::Handle::try_current().is_ok() {
        return tokio::task::spawn_blocking(work).await.ok().flatten();
    }
    work()
}

/// Most bytes of pixels live at once while a photo of `source` size is made into one of `target` size, its
/// own RGB pixels included. The copy its lighting is measured on is smaller than what follows it.
fn peak_bytes(source: (u32, u32), target: (u32, u32)) -> u64 {
    let pixels = |width: u32, height: u32| u64::from(width) * u64::from(height);
    let rgb_and_gray = pixels(source.0, source.1).saturating_mul(4);
    let resize = pixels(source.0, target.1).saturating_add(pixels(target.0, target.1));
    let expansion = pixels(target.0, target.1).saturating_mul(4);
    rgb_and_gray.saturating_add(resize.max(expansion))
}

fn resized_if_unevenly_lit(rgb: &[u8], (width, height): (u32, u32), max_bytes: usize) -> Option<Arc<OcrRaster>> {
    let (new_width, new_height) = read_size((width, height));
    if peak_bytes((width, height), (new_width, new_height)) > max_bytes as u64 {
        return None;
    }
    let rgb = image::ImageBuffer::<image::Rgb<u8>, _>::from_raw(width, height, rgb)?;
    if !is_unevenly_lit(&rgb) {
        return None;
    }
    // The engine reads luminance, and equal channels take a third of the memory to normalize. ~keep
    let gray = crate::image::resize::resize_gray(&imageops::grayscale(&rgb), new_width, new_height)?;
    let mut pixels = Vec::with_capacity(gray.as_raw().len() * 3);
    pixels.extend(gray.as_raw().iter().flat_map(|level| [*level; 3]));
    OcrRaster::from_rgb8(pixels, new_width, new_height).ok().map(Arc::new)
}

fn read_size((width, height): (u32, u32)) -> (u32, u32) {
    let side = width.max(height).max(1);
    let target = READ_SIDE.min(side.saturating_mul(MAX_ENLARGEMENT));
    let scaled = |length: u32| {
        let scaled = (u64::from(length) * u64::from(target) + u64::from(side) / 2) / u64::from(side);
        u32::try_from(scaled).unwrap_or(target).max(1)
    };
    (scaled(width), scaled(height))
}

fn is_unevenly_lit(rgb: &impl image::GenericImageView<Pixel = image::Rgb<u8>>) -> bool {
    let (width, height) = rgb.dimensions();
    let side = width.max(height);
    let small = if side > PROBE_SIDE {
        let scaled = |length: u32| (u64::from(length) * u64::from(PROBE_SIDE) / u64::from(side)).max(1) as u32;
        imageops::grayscale(&imageops::thumbnail(rgb, scaled(width), scaled(height)))
    } else {
        imageops::grayscale(rgb)
    };
    let mut squares: Vec<u32> = (0..small.height() / PROBE_BLOCK)
        .flat_map(|row| (0..small.width() / PROBE_BLOCK).map(move |column| (column, row)))
        .map(|(column, row)| {
            let square = imageops::crop_imm(
                &small,
                column * PROBE_BLOCK,
                row * PROBE_BLOCK,
                PROBE_BLOCK,
                PROBE_BLOCK,
            );
            square
                .to_image()
                .pixels()
                .map(|pixel| u32::from(pixel.0[0]))
                .max()
                .unwrap_or(0)
        })
        .collect();
    squares.sort_unstable();
    let tail = squares.len() * PROBE_TAIL_PERCENT / 100;
    let (Some(dark), Some(bright)) = (squares.get(tail), squares.iter().rev().nth(tail)) else {
        return false;
    };
    (bright - dark) * 100 >= bright * MIN_UNEVENNESS_PERCENT && bright > dark
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{OcrBoundingGeometry, OcrConfidence, TesseractConfig, TesseractOutputFormat};
    use image::{Rgb, RgbImage};

    /// A read of a 1000 by 1000 raster with one word per row, each `(text, top, confidence)`.
    fn read(words: &[(&str, u32, f64)]) -> ExtractedDocument {
        let element = |level, (text, top, recognition): (&str, u32, f64)| OcrElement {
            text: text.to_owned(),
            geometry: OcrBoundingGeometry::Rectangle {
                left: 100,
                top,
                width: 200,
                height: 30,
            },
            confidence: OcrConfidence {
                detection: None,
                recognition,
            },
            level,
            page_number: 1,
            ..Default::default()
        };
        let mut document = ExtractedDocument {
            content: words.iter().map(|(text, ..)| *text).collect::<Vec<_>>().join("\n"),
            ocr_elements: words
                .iter()
                .flat_map(|word| [OcrElementLevel::Line, OcrElementLevel::Word].map(|level| element(level, *word)))
                .collect(),
            ..Default::default()
        };
        crate::ocr_receipt::set_processed_size(&mut document.metadata.additional, 1000, 1000);
        document
    }

    fn page_read(words: &[(&str, u32, f64)]) -> OcrPageRead {
        OcrPageRead::from(read(words))
    }

    fn word_texts(document: &ExtractedDocument) -> Vec<&str> {
        let words = document.ocr_elements.iter();
        words
            .filter(|element| element.level == OcrElementLevel::Word)
            .map(|element| element.text.as_str())
            .collect()
    }

    #[test]
    fn a_photo_gains_only_the_clear_words_and_keeps_its_first_read() {
        let first = read(&[("45,455", 100, 0.92), ("aaa", 200, 0.20), ("50,000", 300, 0.90)]);
        let second = page_read(&[
            ("45,455", 100, 0.95),
            ("SAKURA", 500, 0.91),
            ("Rounding", 600, CLEAR_WORD),
            ("grain", 700, CLEAR_WORD - 0.01),
        ]);
        let merged = add_clear_words(first, second);
        let words = word_texts(&merged);
        for word in ["45,455", "aaa", "50,000", "SAKURA", "Rounding"] {
            assert_eq!(
                words.iter().filter(|read| **read == word).count(),
                1,
                "{word}: {words:?}"
            );
        }
        assert!(!words.contains(&"grain"), "{words:?}");
    }

    /// `TOTAL` stands twice in the first read, which vouches for the spelling of a third one. A scanned page
    /// would take it for the unsure `rOTAL`.
    #[test]
    fn a_word_vouched_for_elsewhere_stands_beside_an_unsure_word_of_a_photo() {
        let first = read(&[("TOTAL", 100, 0.9), ("TOTAL", 200, 0.9), ("rOTAL", 300, 0.40)]);
        let second = || page_read(&[("TOTAL", 100, 0.9), ("TOTAL", 200, 0.9), ("TOTAL", 300, 0.95)]);
        let merged = add_clear_words(first, second());
        assert_eq!(merged.content, "TOTAL\nTOTAL\nTOTAL\nrOTAL");
        let sure = read(&[("TOTAL", 100, 0.9), ("TOTAL", 200, 0.9), ("PAID", 300, 0.9)]);
        assert_eq!(add_clear_words(sure, second()).content, "TOTAL\nTOTAL\nPAID");
    }

    /// The words the two reads share stand in one column, so they tell nothing about the horizontal scale.
    #[test]
    fn a_word_added_to_one_column_lies_where_the_photo_prints_it() {
        let first = read(&[("TOTAL", 100, 0.9), ("CASH", 200, 0.4)]);
        let mut second = read(&[("TOTAL", 200, 0.9), ("CASH", 400, 0.9), ("CHANGE", 800, 0.9)]);
        for element in &mut second.ocr_elements {
            let OcrBoundingGeometry::Rectangle {
                left, width, height, ..
            } = &mut element.geometry
            else {
                unreachable!("the test reads hold rectangles");
            };
            (*left, *width, *height) = (200, 400, 60);
            if element.text == "CHANGE" {
                *left = 1000;
            }
        }
        crate::ocr_receipt::set_processed_size(&mut second.metadata.additional, 2000, 2000);
        let merged = add_clear_words(first, OcrPageRead::from(second));
        let added = merged
            .ocr_elements
            .iter()
            .find(|element| element.text == "CHANGE")
            .unwrap();
        let OcrBoundingGeometry::Rectangle { left, top, width, .. } = added.geometry else {
            panic!("{added:?}");
        };
        assert_eq!((left, top, width), (500, 400, 200));
    }

    #[test]
    fn right_to_left_and_vertical_text_take_no_added_words() {
        let latin = read(&[("TOTAL", 100, 0.4)]);
        let hebrew = read(&[("\u{5E9}\u{5DC}\u{5D5}\u{5DD}", 100, 0.4)]);
        let mixed = read(&[("TOTAL \u{5E9}\u{5DC}\u{5D5}\u{5DD} 12", 100, 0.4)]);
        let vertical = OcrConfig {
            language: vec!["jpn_vert".to_owned()],
            ..Default::default()
        };
        assert!(takes_added_words(&OcrConfig::default(), &latin));
        assert!(!takes_added_words(&OcrConfig::default(), &hebrew));
        assert!(!takes_added_words(&OcrConfig::default(), &mixed));
        assert!(!takes_added_words(&vertical, &latin));
        let merged = add_clear_words(
            latin,
            OcrPageRead::from(read(&[("\u{5E9}\u{5DC}\u{5D5}\u{5DD}", 500, 0.9)])),
        );
        assert_eq!(word_texts(&merged), ["TOTAL"]);
    }

    /// The page's own RGB pixels, its gray ones, and the gray and RGB pixels of the enlarged photo.
    #[tokio::test]
    async fn a_photo_over_the_memory_limit_keeps_its_first_read() {
        let photo = Arc::new(OcrRaster::from_rgb8(paper(120, 480, 640).into_raw(), 480, 640).unwrap());
        let needed = 480 * 640 * 4 + 1725 * 2300 * 4;
        let limits = |max_content_size| SecurityLimits {
            max_content_size,
            ..Default::default()
        };
        let prepared = |budget| prepare(OcrPage::Raster(Arc::clone(&photo)), limits(budget));
        assert!(prepared(needed).await.is_some());
        assert!(prepared(needed - 1).await.is_none());

        let backend = TesseractBackend::new();
        let effective = OcrConfig {
            security_limits: Some(limits(needed - 1)),
            ..Default::default()
        };
        let first = read(&[("TOTAL", 100, 0.4)]);
        let kept = retry(
            Some(&backend),
            OcrPage::Raster(photo),
            (&OcrConfig::default(), &effective),
            None,
            first.clone(),
        )
        .await
        .unwrap();
        assert_eq!(
            serde_json::to_value(&kept).unwrap(),
            serde_json::to_value(&first).unwrap()
        );
    }

    #[test]
    fn a_japanese_page_takes_the_second_read_only_with_more_clear_characters() {
        let first = [("\u{8457}\u{4F5C}\u{5BB6}", 100, 0.9), ("\u{8CFC}\u{8AC7}", 200, 0.4)];
        let clearer = [("\u{8457}\u{4F5C}\u{5BB6}", 100, 0.9), ("\u{8B1B}\u{8AC7}", 200, 0.9)];
        assert_eq!(
            select_clearer(read(&first), read(&clearer)).content,
            read(&clearer).content
        );
        assert_eq!(
            select_clearer(read(&clearer), read(&first)).content,
            read(&clearer).content
        );
        let unsure = [
            ("\u{9589}\u{4F5C}\u{5BB6}", 100, 0.9),
            ("\u{8B1B}\u{8AC7}\u{672C}", 200, 0.7),
        ];
        assert_eq!(
            select_clearer(read(&first), read(&unsure)).content,
            read(&first).content
        );
    }

    #[test]
    fn a_japanese_page_keeps_its_first_read_when_the_second_leaves_more_characters_unsure() {
        let page =
            |clear: &'static str, fair| read(&[(clear, 100, 0.9), ("\u{8B1B}\u{8AC7}\u{672C}\u{5C4B}", 200, fair)]);
        let first = page("\u{8457}\u{4F5C}", 0.6);
        let (worse, better) = (
            page("\u{8457}\u{4F5C}\u{5BB6}", 0.4),
            page("\u{8457}\u{4F5C}\u{5BB6}", 0.6),
        );
        assert_eq!(select_clearer(first.clone(), worse).content, first.content);
        assert_eq!(select_clearer(first, better.clone()).content, better.content);
    }

    #[test]
    fn words_are_added_to_lines_of_text_only() {
        let first = read(&[("TOTAL", 100, 0.4)]);
        for (output_format, takes) in [
            (TesseractOutputFormat::Markdown, true),
            (TesseractOutputFormat::Text, true),
            (TesseractOutputFormat::Hocr, false),
            (TesseractOutputFormat::Tsv, false),
        ] {
            let config = OcrConfig {
                tesseract_config: Some(TesseractConfig {
                    output_format,
                    ..Default::default()
                }),
                ..Default::default()
            };
            assert_eq!(takes_added_words(&config, &first), takes, "{output_format:?}");
        }
    }

    #[tokio::test]
    async fn a_cancel_while_the_lighting_is_measured_ends_the_extraction() {
        let evenly_lit = OcrRaster::from_rgb8(vec![200; 1500 * 2000 * 3], 1500, 2000).unwrap();
        let token = CancellationToken::new();
        let backend = TesseractBackend::new();
        let config = OcrConfig::default();
        let (result, ()) = tokio::join!(
            retry(
                Some(&backend),
                OcrPage::Raster(Arc::new(evenly_lit)),
                (&config, &config),
                Some(&token),
                read(&[("TOTAL", 100, 0.4)]),
            ),
            async { token.cancel() },
        );
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    }

    #[test]
    fn a_failed_second_read_keeps_the_first_and_says_so() {
        let failed: crate::Result<OcrPageRead> = Err(crate::XbergError::ocr("engine stopped at /private/model"));
        let kept = conclude(None, read(&[("TOTAL", 100, 0.4)]), failed, add_clear_words).unwrap();
        assert_eq!(kept.content, "TOTAL");
        assert_eq!(
            kept.processing_warnings[0].message,
            "Optional OCR retry (normalized background) failed (ocr); kept the first read."
        );
    }

    #[test]
    fn a_cancelled_second_read_ends_the_extraction() {
        let token = CancellationToken::new();
        token.cancel();
        let result = conclude(
            Some(&token),
            read(&[("TOTAL", 100, 0.4)]),
            Ok(page_read(&[])),
            add_clear_words,
        );
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    }

    #[test]
    fn only_an_unsure_first_read_is_read_again() {
        let sure = [0.9; 10].map(|confidence| ("word", 100, confidence));
        let mut unsure = sure;
        unsure[0].2 = UNSURE_WORD - 0.01;
        assert!(!reads_unsurely(&read(&sure)));
        assert!(reads_unsurely(&read(&unsure)));
        assert!(!reads_unsurely(&read(&[])));
    }

    #[test]
    fn japanese_and_chinese_letters_mark_an_unspaced_page() {
        assert!(is_mostly_unspaced("\u{8457}\u{4F5C}\u{5BB6}\u{306F} 1936 ab"));
        assert!(!is_mostly_unspaced("TOTAL \u{5186} 1936"));
        assert!(!is_mostly_unspaced("\u{D55C}\u{AD6D}\u{C5B4}"), "Korean prints spaces");
        assert!(!is_mostly_unspaced("1936"));
    }

    #[test]
    fn a_callers_own_settings_and_tiff_frames_are_left_alone() {
        let with_psm = |psm| OcrConfig {
            tesseract_config: Some(TesseractConfig {
                psm,
                ..Default::default()
            }),
            ..Default::default()
        };
        let with_preprocessing = OcrConfig {
            preprocessing: Some(Default::default()),
            ..Default::default()
        };
        let eligible = |config: &OcrConfig, mime| is_eligible(crate::plugins::set::default_plugin_set(), config, mime);
        assert!(eligible(&OcrConfig::default(), "image/jpeg"));
        assert!(eligible(&with_psm(None), "image/png"));
        assert!(!eligible(&with_psm(Some(3)), "image/jpeg"));
        assert!(!eligible(&with_preprocessing, "image/jpeg"));
        assert!(!eligible(&OcrConfig::default(), "image/tiff"));
        let custom_backend = OcrConfig {
            backend: "my-engine".to_owned(),
            ..Default::default()
        };
        assert!(!eligible(&custom_backend, "image/jpeg"));
        let vertical = OcrConfig {
            language: vec!["jpn_vert".to_owned()],
            ..Default::default()
        };
        assert!(eligible(&vertical, "image/jpeg"));
    }

    /// Paper whose brightness falls from 200 on the left to `right` on the right, printed with dark bars.
    fn paper(right: u32, width: u32, height: u32) -> RgbImage {
        RgbImage::from_fn(width, height, |x, y| {
            let light = 200 - (200 - right) * x / width;
            let level = if y % 16 < 4 { light / 4 } else { light };
            Rgb([u8::try_from(level).expect("a gray level"); 3])
        })
    }

    #[test]
    fn a_shadow_across_the_paper_is_uneven_lighting_and_print_is_not() {
        for (width, height) in [(480, 640), (1500, 2000)] {
            assert!(is_unevenly_lit(&paper(120, width, height)));
            assert!(!is_unevenly_lit(&paper(200, width, height)));
            assert!(!is_unevenly_lit(&paper(190, width, height)));
        }
        assert!(!is_unevenly_lit(&paper(120, 20, 20)), "too small to measure");
        assert!(!is_unevenly_lit(&RgbImage::new(640, 640)), "black throughout");
    }

    #[test]
    fn a_photo_is_read_at_one_size_unless_it_is_tiny() {
        assert_eq!(read_size((864, 1296)), (1533, READ_SIDE));
        assert_eq!(read_size((3264, 1836)), (READ_SIDE, 1294));
        assert_eq!(read_size((100, 200)), (400, 800));
        assert_eq!(read_size((5000, 1)), (READ_SIDE, 1));
    }
}
