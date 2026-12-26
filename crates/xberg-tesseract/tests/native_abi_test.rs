//! Behavioural checks for Tesseract C entry points whose types are easy to declare incorrectly:
//! orientation, word font attributes and choice-iterator text ownership, plus iterator
//! invalidation. They need `eng.traineddata` resolved from `TESSDATA_PREFIX`.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test binaries print by design; org logging policy exempts tests
use std::path::PathBuf;
use xberg_tesseract::{TessOrientation, TessTextlineOrder, TessWritingDirection, TesseractAPI, TesseractError};

fn tessdata_dir() -> PathBuf {
    let prefix =
        std::env::var("TESSDATA_PREFIX").expect("TESSDATA_PREFIX must point at a directory with eng.traineddata");
    let prefix = PathBuf::from(prefix);
    let dir = if prefix.ends_with("tessdata") {
        prefix
    } else {
        prefix.join("tessdata")
    };
    assert!(
        dir.join("eng.traineddata").exists(),
        "eng.traineddata missing in {}",
        dir.display()
    );
    dir
}

fn image_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../test_documents/images")
        .join(name)
        .canonicalize()
        .expect("test image must exist")
}

fn new_engine() -> TesseractAPI {
    let api = TesseractAPI::new().expect("create engine");
    api.init(tessdata_dir().to_str().expect("utf-8 tessdata path"), "eng")
        .expect("init engine");
    api
}

fn set_image(api: &TesseractAPI, name: &str) {
    let img = image::open(image_path(name)).expect("open image").to_rgb8();
    let (width, height) = img.dimensions();
    api.set_image(img.as_raw(), width as i32, height as i32, 3, 3 * width as i32)
        .expect("set image");
}

#[test]
fn orientation_is_reported_without_a_native_status() {
    let api = new_engine();
    set_image(&api, "simple_table.png");
    api.recognize().expect("recognize");
    let layout = api.get_page_iterator().expect("page iterator");
    let (orientation, writing_direction, textline_order, _deskew) = layout.orientation().expect("orientation");
    assert_eq!(orientation, TessOrientation::ORIENTATION_PAGE_UP);
    assert_eq!(writing_direction, TessWritingDirection::WRITING_DIRECTION_LEFT_TO_RIGHT);
    assert_eq!(textline_order, TessTextlineOrder::TEXTLINE_ORDER_TOP_TO_BOTTOM);
}

#[test]
fn lstm_words_have_no_font_attributes() {
    let api = new_engine();
    set_image(&api, "test_hello_world.png");
    api.recognize().expect("recognize");
    let words = api.get_iterator().expect("result iterator");

    let outcome = words.extract_all_words().expect("words");
    assert!(!outcome.words.is_empty());
    assert!(outcome.words.iter().all(|word| word.font_attrs.is_none()));
}

#[test]
fn choice_text_can_be_read_repeatedly_without_being_freed() {
    let api = new_engine();
    api.set_variable("lstm_choice_mode", "1").expect("choice mode");
    set_image(&api, "test_hello_world.png");
    api.recognize().expect("recognize");
    let words = api.get_iterator().expect("result iterator");
    let choices = words.choices().expect("choice iterator");

    let first = choices.get_utf8_text().expect("choice text");
    assert_eq!(first, "H");
    for _ in 0..100 {
        assert_eq!(choices.get_utf8_text().expect("choice text"), first);
    }
    assert!(choices.confidence().expect("confidence") > 0.0);
}

/// Tesseract's choice iterator asserts that the current word is non-null and aborts the process
/// without a pre-check, so an exhausted iterator must be refused before the native call.
#[test]
fn choice_iterator_is_refused_after_the_last_word() {
    let api = new_engine();
    api.set_variable("lstm_choice_mode", "1").expect("choice mode");
    set_image(&api, "test_hello_world.png");
    api.recognize().expect("recognize");
    let words = api.get_iterator().expect("result iterator");
    // Reading every word leaves the iterator past the last one.
    assert!(words.extract_all_words().expect("words").words.len() > 1);

    assert!(matches!(words.choices(), Err(TesseractError::InvalidParameterError)));
}

#[test]
fn choice_iterator_is_refused_on_an_empty_page() {
    let api = new_engine();
    api.set_variable("lstm_choice_mode", "1").expect("choice mode");
    api.set_image(&[255; 64 * 64], 64, 64, 1, 64).expect("set blank image");
    api.get_utf8_text().expect("recognize the blank page");
    let words = api.get_iterator().expect("result iterator");

    assert!(matches!(words.choices(), Err(TesseractError::InvalidParameterError)));
}

#[test]
fn iterator_fails_once_the_engine_recognizes_again() {
    let api = new_engine();
    set_image(&api, "test_hello_world.png");
    api.recognize().expect("recognize");
    let words = api.get_iterator().expect("result iterator");
    assert!(!words.extract_all_words().expect("current result").words.is_empty());

    api.recognize().expect("recognize again");

    assert!(matches!(words.extract_all_words(), Err(TesseractError::StaleIterator)));
}

#[test]
fn iterator_fails_once_the_image_is_replaced() {
    let api = new_engine();
    set_image(&api, "test_hello_world.png");
    api.recognize().expect("recognize");
    let page = api.get_page_iterator().expect("page iterator");
    assert!(page.begin().is_ok());

    set_image(&api, "invoice_image.png");

    assert!(matches!(page.begin(), Err(TesseractError::StaleIterator)));
}

#[test]
fn iterator_stays_valid_across_reads_of_the_same_result() {
    let api = new_engine();
    set_image(&api, "test_hello_world.png");
    api.recognize().expect("recognize");
    let words = api.get_iterator().expect("result iterator");

    let text = api.get_utf8_text().expect("text");
    let _ = api.get_tsv_text(0).expect("tsv");

    assert!(!text.trim().is_empty());
    assert!(!words.extract_all_words().expect("same result").words.is_empty());
}

#[test]
fn choice_iterator_fails_once_the_result_is_replaced() {
    let api = new_engine();
    api.set_variable("lstm_choice_mode", "1").expect("choice mode");
    set_image(&api, "test_hello_world.png");
    api.recognize().expect("recognize");
    let words = api.get_iterator().expect("result iterator");
    let choices = words.choices().expect("choice iterator");
    assert!(choices.get_utf8_text().is_ok());

    api.clear().expect("clear");

    assert!(matches!(choices.get_utf8_text(), Err(TesseractError::StaleIterator)));
}

#[test]
fn iterator_over_a_blank_page_fails_once_a_getter_recognizes_again() {
    let api = new_engine();
    api.set_image(&[255; 64 * 64], 64, 64, 1, 64).expect("set blank image");
    api.recognize().expect("recognize blank page");
    let words = api.get_iterator().expect("result iterator");

    let _ = api.get_utf8_text();

    assert!(matches!(words.extract_all_words(), Err(TesseractError::StaleIterator)));
}

/// Tesseract never marks an empty recognition final, so every text getter on a blank page
/// recognizes again and replaces `PAGE_RES`. The second getter must also end the iterators the
/// first one left valid.
#[test]
fn iterator_over_a_blank_page_fails_once_a_lazy_getter_recognizes_again() {
    let api = new_engine();
    api.set_image(&[255; 64 * 64], 64, 64, 1, 64).expect("set blank image");
    api.get_utf8_text().expect("recognize the blank page");
    let words = api.get_iterator().expect("result iterator");

    api.get_utf8_text().expect("recognize the blank page again");

    assert!(matches!(words.extract_all_words(), Err(TesseractError::StaleIterator)));
}
