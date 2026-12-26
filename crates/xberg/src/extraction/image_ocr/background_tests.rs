//! A transparent picture with dark and light ink is read on grey, white and black.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;

use super::*;
use crate::cancellation::CancellationToken;
use crate::core::config::{ExtractionConfig, OcrConfig};
use crate::core::extractor::cacheability;
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use crate::types::{OcrBoundingGeometry, OcrConfidence, OcrElement, OcrElementLevel};

const SURE: f64 = 0.9;
const DOUBTFUL: f64 = 0.3;

/// What the engine answers for one background.
#[derive(Clone, Copy)]
pub(crate) enum Answer {
    Words(&'static [(&'static str, f64)]),
    Unmeasured(&'static str),
    Fails,
}

/// Tells the backgrounds apart by the last pixel, which is fully transparent in the picture.
pub(crate) struct ByBackground {
    name: &'static str,
    on_grey: Answer,
    on_white: Answer,
    on_black: Answer,
    /// Ask for the stop in the read with this number, counted from 1.
    stop_in_read: Option<(usize, CancellationToken)>,
    pub(crate) reads: Mutex<Vec<&'static str>>,
}

impl ByBackground {
    pub(crate) fn new(name: &'static str, on_grey: Answer, on_white: Answer, on_black: Answer) -> Self {
        Self {
            name,
            on_grey,
            on_white,
            on_black,
            stop_in_read: None,
            reads: Mutex::default(),
        }
    }
}

impl Plugin for ByBackground {
    fn name(&self) -> &str {
        self.name
    }

    fn version(&self) -> String {
        "1.0.0".to_string()
    }

    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

/// The word at place `index` of the picture.
fn word(index: usize, text: &str, recognition: f64) -> OcrElement {
    OcrElement {
        text: text.to_string(),
        level: OcrElementLevel::Word,
        geometry: OcrBoundingGeometry::Rectangle {
            left: 60 * index as u32,
            top: 0,
            width: 50,
            height: 10,
        },
        confidence: OcrConfidence {
            detection: None,
            recognition,
        },
        page_number: 1,
        ..Default::default()
    }
}

#[async_trait]
impl OcrBackend for ByBackground {
    async fn process_image(&self, image_bytes: &[u8], _config: &OcrConfig) -> crate::Result<ExtractedDocument> {
        let pixels = image::load_from_memory(image_bytes)
            .expect("decode OCR input")
            .into_rgb8();
        let last = pixels.get_pixel(pixels.width() - 1, pixels.height() - 1);
        let (background, answer) = match last.0 {
            [152, 152, 152] => ("grey", self.on_grey),
            [255, 255, 255] => ("white", self.on_white),
            [0, 0, 0] => ("black", self.on_black),
            other => panic!("no background: {other:?}"),
        };
        let number = {
            let mut reads = self.reads.lock().expect("reads lock");
            reads.push(background);
            reads.len()
        };
        if let Some((stop_at, token)) = &self.stop_in_read
            && *stop_at == number
        {
            token.request_stop();
        }
        let elements = match answer {
            Answer::Fails => {
                return Err(crate::XbergError::Ocr {
                    message: "this background fails".to_string(),
                    source: None,
                });
            }
            Answer::Words(words) => words
                .iter()
                .enumerate()
                .map(|(index, &(text, recognition))| word(index, text, recognition))
                .collect(),
            Answer::Unmeasured(text) => {
                let mut element = word(0, text, 0.0);
                element.mark_recognition_confidence_unavailable();
                vec![element]
            }
        };
        let texts: Vec<&str> = elements
            .iter()
            .map(|element: &OcrElement| element.text.as_str())
            .collect();
        Ok(ExtractedDocument {
            content: texts.join(" "),
            ocr_elements: Some(elements),
            ..Default::default()
        })
    }

    fn supports_language(&self, _lang: &str) -> bool {
        true
    }

    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
}

/// Visible colours `left` and `right`, then fully transparent pixels that hide black.
fn two_ink_png(left: [u8; 3], right: [u8; 3]) -> Vec<u8> {
    let picture = image::RgbaImage::from_fn(400, 200, |x, _| match x {
        0..100 => image::Rgba([left[0], left[1], left[2], 255]),
        100..200 => image::Rgba([right[0], right[1], right[2], 255]),
        _ => image::Rgba([0, 0, 0, 0]),
    });
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(picture)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("encode PNG");
    png
}

pub(crate) fn mixed_ink_png() -> Vec<u8> {
    two_ink_png([10, 20, 30], [250, 250, 250])
}

pub(crate) fn picture(data: Vec<u8>) -> ExtractedImage {
    ExtractedImage {
        data: Bytes::from(data),
        format: std::borrow::Cow::Borrowed("png"),
        ..Default::default()
    }
}

/// The settings of the caller ask for the elements, so a test sees the elements of every read.
pub(crate) fn config(backend: &str) -> ExtractionConfig {
    ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: backend.to_string(),
            element_config: Some(crate::types::OcrElementConfig {
                include_elements: true,
                min_level: OcrElementLevel::Word,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// The text of each picture, the backgrounds in the order they were read, and the images.
async fn read(backend: ByBackground, pictures: Vec<Vec<u8>>) -> (Vec<String>, Vec<&'static str>, Vec<ExtractedImage>) {
    let name = backend.name;
    let backend = Arc::new(backend);
    let config = config(name).with_plugin_set(crate::plugins::set::PluginSet::with_only_ocr_backend(backend.clone()));
    let images = pictures.into_iter().map(picture).collect();
    let images = process_images_with_ocr(
        images,
        &config,
        &Default::default(),
        &mut Vec::new(),
        None,
        &mut WordBoxes::default(),
    )
    .await
    .expect("embedded-image OCR");
    let texts = images
        .iter()
        .map(|image| {
            image
                .ocr_result
                .as_ref()
                .map_or(String::new(), |read| read.content.clone())
        })
        .collect();
    let reads = backend.reads.lock().expect("reads lock").clone();
    (texts, reads, images)
}

fn words_of(text: &str) -> Vec<&str> {
    let mut words: Vec<&str> = text.split_whitespace().collect();
    words.sort_unstable();
    words
}

const LABELS: Answer = Answer::Words(&[("Detect", SURE), ("the", SURE), ("signal", SURE)]);
const NOTHING: Answer = Answer::Words(&[]);

/// A word that only the read on white or on black finds joins the text and its elements.
#[tokio::test]
async fn words_that_only_white_or_black_shows_are_added() {
    let backend = ByBackground::new(
        "white-and-black-add-test-backend",
        Answer::Words(&[("chain", SURE)]),
        Answer::Words(&[("chain", SURE), ("Product", SURE)]),
        Answer::Words(&[
            ("chain", SURE),
            ("Product", SURE),
            ("innovation", SURE),
            ("lea", DOUBTFUL),
        ]),
    );
    let (texts, reads, images) = read(backend, vec![mixed_ink_png()]).await;
    assert_eq!(reads, ["grey", "white", "black"]);
    assert_eq!(words_of(&texts[0]), ["Product", "chain", "innovation"]);
    let elements = images[0]
        .ocr_result
        .as_ref()
        .and_then(|read| read.ocr_elements.as_deref())
        .unwrap_or_default();
    for added in ["Product", "innovation"] {
        let found = elements
            .iter()
            .filter(|element| element.level == OcrElementLevel::Word && element.text == added);
        assert_eq!(found.count(), 1, "{added} has not exactly one element");
    }
}

/// At a place where grey reads another word, a word joins only when the engine is surer of it, and a
/// second number never does. The text and the elements of the picture agree.
#[tokio::test]
async fn another_word_at_a_place_of_grey_joins_only_when_it_is_surer() {
    for (name, on_grey, on_white, expected) in [
        (
            "surer-word-test-backend",
            Answer::Words(&[("abelling", DOUBTFUL)]),
            Answer::Words(&[("labelling", SURE)]),
            vec!["abelling", "labelling"],
        ),
        (
            "less-sure-word-test-backend",
            Answer::Words(&[("the", SURE)]),
            Answer::Words(&[("tae", 0.7)]),
            vec!["the"],
        ),
        (
            "as-sure-word-test-backend",
            Answer::Words(&[("the", SURE)]),
            Answer::Words(&[("tae", SURE)]),
            vec!["the"],
        ),
        (
            "two-numbers-test-backend",
            Answer::Words(&[("1990", DOUBTFUL)]),
            Answer::Words(&[("1980", SURE)]),
            vec!["1990"],
        ),
        (
            "number-over-word-test-backend",
            Answer::Words(&[("zz", DOUBTFUL)]),
            Answer::Words(&[("2", SURE)]),
            vec!["2", "zz"],
        ),
    ] {
        let backend = ByBackground::new(name, on_grey, on_white, NOTHING);
        let (texts, reads, images) = read(backend, vec![mixed_ink_png()]).await;
        assert_eq!(reads, ["grey", "white", "black"], "{name}");
        assert_eq!(words_of(&texts[0]), expected, "{name}");
        let read = images[0].ocr_result.as_ref().expect("OCR result");
        let elements = read.ocr_elements.as_deref().unwrap_or_default().iter();
        let mut words: Vec<&str> = elements
            .filter(|element| element.level == OcrElementLevel::Word)
            .map(|element| element.text.as_str())
            .collect();
        words.sort_unstable();
        assert_eq!(words, expected, "{name}");
    }
}

/// Where grey reads nothing and white and black disagree, white joins first, and black joins too only
/// when the engine is surer of it.
#[tokio::test]
async fn white_and_black_that_disagree_at_an_empty_place_of_grey_join_by_confidence() {
    for (name, on_black, expected) in [
        (
            "surer-black-test-backend",
            Answer::Words(&[("labelling", 0.9)]),
            vec!["labelling", "lapelling"],
        ),
        (
            "less-sure-black-test-backend",
            Answer::Words(&[("labelling", 0.6)]),
            vec!["lapelling"],
        ),
    ] {
        let backend = ByBackground::new(name, NOTHING, Answer::Words(&[("lapelling", 0.7)]), on_black);
        let (texts, reads, _) = read(backend, vec![mixed_ink_png()]).await;
        assert_eq!(reads, ["grey", "white", "black"], "{name}");
        assert_eq!(words_of(&texts[0]), expected, "{name}");
    }
}

/// A cancelled extraction starts no added read, and does not record that a limit overtook one.
#[tokio::test]
async fn a_cancelled_extraction_starts_no_added_read() {
    let token = CancellationToken::new();
    let reads = backgrounds::PictureReads::new(&Bytes::from(mixed_ink_png()), &Default::default());
    assert!(reads.has_others());
    token.cancel();
    let started = std::sync::atomic::AtomicBool::new(false);
    let (cacheable, content) = cacheability::scope(async {
        cacheability::with_ocr_request(Some(&token), true, async {
            let mut result = Ok(ExtractedDocument::default());
            reads
                .add_others(&mut result, |_| async {
                    started.store(true, std::sync::atomic::Ordering::Relaxed);
                    Ok(ExtractedDocument::default())
                })
                .await;
            (cacheability::is_cacheable(), result.expect("the first read").content)
        })
        .await
    })
    .await;
    assert!(!started.into_inner(), "a read started after the cancellation");
    assert!(cacheable, "a cancellation is not a time limit");
    assert_eq!(content, "");
}

/// Every word of the read on grey stays, a doubtful one too, whatever the other reads say.
#[tokio::test]
async fn no_word_of_the_read_on_grey_is_removed() {
    let backend = ByBackground::new(
        "grey-words-stay-test-backend",
        Answer::Words(&[("Follow", DOUBTFUL), ("blog", DOUBTFUL)]),
        LABELS,
        NOTHING,
    );
    let (texts, _, _) = read(backend, vec![mixed_ink_png()]).await;
    assert_eq!(words_of(&texts[0]), ["Detect", "Follow", "blog", "signal", "the"]);
}

/// Grey keeps one kind of ink as far from it as white or black does, so one kind is read once.
#[tokio::test]
async fn a_picture_with_one_kind_of_ink_is_read_once() {
    let backend = ByBackground::new("one-ink-test-backend", Answer::Fails, LABELS, Answer::Fails);
    let dark = two_ink_png([10, 20, 30], [200, 50, 60]);
    let (texts, reads, _) = read(backend, vec![dark]).await;
    assert_eq!(texts, ["Detect the signal"]);
    assert_eq!(reads, ["white"]);
}

#[tokio::test]
async fn a_failed_added_read_keeps_the_others_and_stays_out_of_the_cache() {
    let backend = ByBackground::new("added-read-fails-test-backend", LABELS, Answer::Fails, NOTHING);
    let ((texts, reads, images), cacheable) = cacheability::scope(async {
        let result = read(backend, vec![mixed_ink_png()]).await;
        (result, cacheability::is_cacheable())
    })
    .await;
    assert_eq!(texts, ["Detect the signal"]);
    assert_eq!(reads, ["grey", "white", "black"]);
    assert!(!cacheable, "a result with a failed read must not be cached");
    let warnings: Vec<&str> = images[0]
        .ocr_result
        .iter()
        .flat_map(|read| &read.processing_warnings)
        .map(|warning| warning.message.as_ref())
        .collect();
    assert_eq!(
        warnings,
        ["Optional OCR retry (background) failed (ocr); kept the first read."]
    );
}

#[tokio::test]
async fn a_reached_time_limit_keeps_the_first_read_and_stays_out_of_the_cache() {
    let token = CancellationToken::new();
    let mut backend = ByBackground::new("time-limit-test-backend", LABELS, LABELS, LABELS);
    backend.stop_in_read = Some((1, token.clone()));
    let ((texts, reads, _), cacheable) = cacheability::scope(async {
        cacheability::with_ocr_request(Some(&token), true, async {
            let result = read(backend, vec![mixed_ink_png()]).await;
            (result, cacheability::is_cacheable())
        })
        .await
    })
    .await;
    assert_eq!(texts, ["Detect the signal"]);
    assert_eq!(reads, ["grey"]);
    assert!(!cacheable, "a result without its added reads must not be cached");
}

/// Without a measured confidence nothing keeps misreads out, so the engine is asked once.
#[tokio::test]
async fn an_engine_without_confidence_reads_once() {
    let backend = ByBackground::new(
        "no-confidence-test-backend",
        Answer::Unmeasured("Product chain"),
        Answer::Unmeasured("other"),
        Answer::Unmeasured("other"),
    );
    let (texts, reads, _) = read(backend, vec![mixed_ink_png()]).await;
    assert_eq!(texts, ["Product chain"]);
    assert_eq!(reads, ["grey"]);
}

#[tokio::test]
async fn identical_transparent_pictures_share_their_reads() {
    let backend = ByBackground::new("shared-reads-test-backend", LABELS, NOTHING, NOTHING);
    let png = mixed_ink_png();
    let (texts, reads, _) = read(backend, vec![png.clone(), png]).await;
    assert_eq!(texts, ["Detect the signal", "Detect the signal"]);
    assert_eq!(reads, ["grey", "white", "black"]);
}

/// The picture after its read on the PDF gap route.
async fn gap_read(backend: Arc<ByBackground>) -> ExtractedImage {
    let config = config(backend.name);
    let resolved = ResolvedOcrBackend {
        backend: Ok(backend as Arc<dyn OcrBackend>),
        builtin_tesseract: None,
    };
    let image = picture(mixed_ink_png());
    let placement =
        pdf_gap::Placement::new(&image, 1, (400, 200), 72.0, &Default::default()).expect("a placement to enlarge");
    let mut word_boxes = WordBoxes::default();
    let (image, _) = pdf_gap::process(
        image,
        placement,
        resolved,
        &config,
        "",
        &mut word_boxes,
        &mut Vec::new(),
    )
    .await
    .expect("gap read");
    image
}

/// The PDF gap route reads its picture itself and follows the same rule.
#[tokio::test]
async fn the_pdf_gap_read_adds_the_words_of_white_and_black() {
    let backend = Arc::new(ByBackground::new(
        "gap-background-test-backend",
        NOTHING,
        LABELS,
        NOTHING,
    ));
    let text = gap_read(backend.clone()).await.ocr_result.expect("OCR result").content;
    assert_eq!(text, "Detect the signal");
    let reads = backend.reads.lock().expect("reads lock");
    assert_eq!(reads[0], "grey");
    assert_eq!(reads[reads.len() - 2..], ["white", "black"]);
}

/// An engine whose first read, with `answer`, meets the time limit, and the token of its extraction.
/// Another picture of that extraction opened the grace period in an added read.
pub(crate) fn limit_in_the_first_read(name: &'static str, answer: Answer) -> (ByBackground, CancellationToken) {
    let token = CancellationToken::new();
    token.note_background_read_overtaken();
    let mut backend = ByBackground::new(name, answer, answer, answer);
    backend.stop_in_read = Some((1, token.clone()));
    (backend, token)
}

/// Whether a first read with `answer`, during which the limit is reached, loses text.
async fn loses_text_when_the_limit_falls_in_the_first_read(name: &'static str, answer: Answer) -> bool {
    let (backend, token) = limit_in_the_first_read(name, answer);
    cacheability::with_ocr_request(Some(&token), true, async {
        read(backend, vec![mixed_ink_png()]).await;
    })
    .await;
    token.lost_text_to_time_limit()
}

#[tokio::test]
async fn a_picture_that_the_limit_leaves_unread_counts_as_lost_text() {
    assert!(loses_text_when_the_limit_falls_in_the_first_read("unread-picture-test-backend", Answer::Fails).await);
}

/// An engine that does not watch the limit still gives the read: nothing is lost.
#[tokio::test]
async fn a_first_read_that_ends_after_the_limit_loses_nothing() {
    assert!(!loses_text_when_the_limit_falls_in_the_first_read("late-first-read-test-backend", LABELS).await);
}

#[tokio::test]
async fn a_picture_that_the_limit_leaves_unread_on_the_pdf_gap_route_counts_as_lost_text() {
    for (name, answer, lost) in [
        ("unread-gap-picture-test-backend", Answer::Fails, true),
        ("late-gap-read-test-backend", LABELS, false),
    ] {
        let (backend, token) = limit_in_the_first_read(name, answer);
        cacheability::with_ocr_request(Some(&token), true, gap_read(Arc::new(backend))).await;
        assert_eq!(token.lost_text_to_time_limit(), lost, "{name}");
    }
}
