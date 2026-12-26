//! A C++ exception inside a read is an error, ends the iterators and leaves the engine usable.
//!
//! The test binary supplies its own `operator new`, which throws `std::bad_alloc` once on request.
#![cfg(target_os = "linux")]
#![allow(unsafe_code)]

use std::cell::Cell;
use std::ffi::c_void;
use xberg_tesseract::{Result, TessPageIteratorLevel, TesseractAPI, TesseractError};

thread_local! {
    static FAIL_NEXT: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "C-unwind" {
    #[link_name = "_ZSt17__throw_bad_allocv"]
    fn throw_bad_alloc() -> !;
}

/// C++ `operator new(size_t)`.
#[unsafe(no_mangle)]
extern "C-unwind" fn _Znwm(size: usize) -> *mut c_void {
    if FAIL_NEXT.replace(false) {
        // SAFETY: libstdc++ throws; every caller on this path is C++.
        unsafe { throw_bad_alloc() }
    }
    // SAFETY: plain allocation; the default `operator delete` releases it with `free`.
    unsafe { libc::malloc(size.max(1)) }
}

fn check(read: fn(&TesseractAPI) -> Result<()>) {
    let page = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../xberg/tests/fixtures/ocr/vertical_japanese_horizontal_heading.png"
    );
    let page = image::open(page).unwrap().to_luma8();
    let (width, height) = (page.width() as i32, page.height() as i32);
    let api = TesseractAPI::new().unwrap();
    api.init(std::env::var("TESSDATA_PREFIX").unwrap(), "eng").unwrap();
    let set_image = || api.set_image(page.as_raw(), width, height, 1, width).unwrap();
    set_image();
    let text = api.get_utf8_text().unwrap();
    let words = api.get_iterator().unwrap();
    assert!(words.get_utf8_text(TessPageIteratorLevel::RIL_WORD).is_ok());

    FAIL_NEXT.set(true);
    let failed = read(&api);
    assert!(!FAIL_NEXT.replace(false), "the read made no allocation");

    assert!(matches!(failed, Err(TesseractError::OcrError)), "{failed:?}");
    let word = words.get_utf8_text(TessPageIteratorLevel::RIL_WORD);
    assert!(matches!(word, Err(TesseractError::StaleIterator)), "{word:?}");
    set_image();
    assert_eq!(api.get_utf8_text().unwrap(), text);
}

macro_rules! reads {
    ($($name:ident: $read:expr;)*) => {
        $(#[test]
        fn $name() {
            check(|api| $read(api).map(drop));
        })*
    };
}

reads! {
    words: TesseractAPI::get_words;
    regions: TesseractAPI::get_regions;
    textlines: TesseractAPI::get_textlines;
    component_images: |api: &TesseractAPI| api.get_component_images(TessPageIteratorLevel::RIL_WORD, true);
    utf8_text: TesseractAPI::get_utf8_text;
    mean_confidence: TesseractAPI::mean_text_conf;
    word_confidences: TesseractAPI::get_word_confidences;
    all_word_confidences: TesseractAPI::all_word_confidences;
}
