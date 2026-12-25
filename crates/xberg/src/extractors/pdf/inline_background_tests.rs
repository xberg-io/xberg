use super::*;
use crate::extraction::image_ocr::background_tests::{
    Answer, ByBackground, config, limit_in_the_first_read, mixed_ink_png, picture,
};

/// The inline-image route adds the words of white and black, as the other routes do.
#[tokio::test]
#[serial_test::serial]
async fn an_inline_image_adds_the_words_of_white_and_black() {
    const NAME: &str = "inline-background-test-backend";
    let labels = Answer::Words(&[("Detect", 0.9), ("the", 0.9), ("signal", 0.9)]);
    let nothing = Answer::Words(&[]);
    let backend = std::sync::Arc::new(ByBackground::new(NAME, nothing, labels, nothing));
    crate::plugins::register_ocr_backend(backend.clone()).expect("register the test backend");
    let mut images = [picture(mixed_ink_png())];
    let outcome = apply_inline_image_ocr(&mut images, &config(NAME)).await;
    let _ = crate::plugins::unregister_ocr_backend(NAME);
    outcome.expect("inline image OCR");
    let read = images[0].ocr_result.as_ref().expect("OCR result");
    assert_eq!(read.content, "Detect the signal");
    assert_eq!(*backend.reads.lock().expect("reads lock"), ["grey", "white", "black"]);
}

/// A picture that the time limit leaves unread counts as lost text, with one kind of ink or with two.
#[tokio::test]
#[serial_test::serial]
async fn an_inline_image_that_the_limit_leaves_unread_counts_as_lost_text() {
    const NAME: &str = "unread-inline-image-test-backend";
    let opaque = {
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(40, 20, image::Rgb([255; 3])))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode PNG");
        png
    };
    for (route, data) in [("read once", opaque), ("read on more backgrounds", mixed_ink_png())] {
        let (backend, token) = limit_in_the_first_read(NAME, Answer::Fails);
        crate::plugins::register_ocr_backend(std::sync::Arc::new(backend)).expect("register the test backend");
        let mut images = [picture(data)];
        images[0].page_number = Some(4);
        let config = config(NAME);
        let read = apply_inline_image_ocr(&mut images, &config);
        let _ = crate::core::extractor::cacheability::with_ocr_request(Some(&token), true, read).await;
        let _ = crate::plugins::unregister_ocr_backend(NAME);
        assert!(token.lost_text_to_time_limit(), "{route}");
        assert_eq!(token.unread_pictures(), 1, "{route}");
        assert_eq!(token.first_page_with_an_unread_picture(), Some(4), "{route}");
    }
}
