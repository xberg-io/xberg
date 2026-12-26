use super::*;

#[test]
fn should_preserve_grayscale_when_binarization_is_disabled() {
    let config = ImagePreprocessingConfig {
        deskew: false,
        binarization_method: "none".to_string(),
        ..Default::default()
    };
    let mut rgb = Vec::with_capacity(64 * 64 * 3);
    for value in 0..(64 * 64) {
        let gray = (value % 256) as u8;
        rgb.extend_from_slice(&[gray, gray, gray]);
    }
    let expected = Pix::from_raw_rgb(&rgb, 64, 64).unwrap().to_grayscale().unwrap();
    let pix = Pix::from_raw_rgb(&rgb, 64, 64).unwrap();

    let processed = preprocess_pix(pix, &config).unwrap();
    let expected_stats = expected.grayscale_stats(192, 1).unwrap();
    let processed_stats = processed.grayscale_stats(192, 1).unwrap();
    let (_, low_threshold_fraction) = processed.grayscale_stats(64, 1).unwrap();
    let (_, high_threshold_fraction) = processed_stats;

    assert_eq!(
        processed.depth(),
        8,
        "disabled binarization must retain grayscale samples"
    );
    assert_eq!(
        processed_stats, expected_stats,
        "none must not enhance grayscale pixels"
    );
    assert!(
        low_threshold_fraction > high_threshold_fraction,
        "none must retain intermediate grayscale levels"
    );
}

#[test]
fn should_accept_off_as_disabled_binarization_alias() {
    let off_config = ImagePreprocessingConfig {
        deskew: false,
        binarization_method: "off".to_string(),
        ..Default::default()
    };
    let none_config = ImagePreprocessingConfig {
        deskew: false,
        binarization_method: "none".to_string(),
        ..Default::default()
    };
    let mut rgb = Vec::with_capacity(64 * 64 * 3);
    for value in 0..(64 * 64) {
        let gray = (value % 256) as u8;
        rgb.extend_from_slice(&[gray, gray, gray]);
    }

    let off = preprocess_pix(Pix::from_raw_rgb(&rgb, 64, 64).unwrap(), &off_config).unwrap();
    let none = preprocess_pix(Pix::from_raw_rgb(&rgb, 64, 64).unwrap(), &none_config).unwrap();

    assert_eq!(off.depth(), 8);
    assert_eq!(
        off.grayscale_stats(64, 1).unwrap(),
        none.grayscale_stats(64, 1).unwrap()
    );
    assert_eq!(
        off.grayscale_stats(192, 1).unwrap(),
        none.grayscale_stats(192, 1).unwrap()
    );
}

#[test]
fn should_reject_deskew_without_binarization() {
    let config = ImagePreprocessingConfig {
        deskew: true,
        binarization_method: "none".to_string(),
        ..Default::default()
    };
    let pix = Pix::from_raw_rgb(&vec![200; 64 * 64 * 3], 64, 64).unwrap();

    let result = preprocess_pix(pix, &config);

    assert!(matches!(
        result,
        Err(OcrError::InvalidConfiguration(message))
            if message == "deskew must be false when binarization_method is none or off"
    ));
}

#[test]
fn should_reject_unknown_binarization_method() {
    let config = ImagePreprocessingConfig {
        binarization_method: "unknown".to_string(),
        ..Default::default()
    };
    let pix = Pix::from_raw_rgb(&vec![200; 64 * 64 * 3], 64, 64).unwrap();

    let result = preprocess_pix(pix, &config);

    assert!(matches!(result, Err(OcrError::InvalidConfiguration(_))));
}

/// A `tracing` `Layer` that records every emitted event's level and formatted
/// `message` field, for GH#1785's silent-adaptive/Sauvola-fallback regression tests.
#[derive(Clone, Default)]
struct EventCapture {
    events: std::sync::Arc<std::sync::Mutex<Vec<(tracing::Level, String)>>>,
}

impl<S> tracing_subscriber::Layer<S> for EventCapture
where
    S: tracing::Subscriber,
{
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
        struct MessageVisitor(String);
        impl tracing::field::Visit for MessageVisitor {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }
        let mut visitor = MessageVisitor(String::new());
        event.record(&mut visitor);
        self.events.lock().unwrap().push((*event.metadata().level(), visitor.0));
    }
}

fn warn_messages(capture: &EventCapture) -> Vec<String> {
    capture
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(level, _)| *level == tracing::Level::WARN)
        .map(|(_, message)| message.clone())
        .collect()
}

/// GH#1785: an image too small for `adaptive` binarization silently fell back to
/// Otsu with no observable signal, so a caller who asked for `adaptive` had no way
/// to tell their request was downgraded. `preprocessing.rs:107-121`'s fallback arm
/// must now emit a WARN naming both the requested and the fallback method.
#[test]
fn should_warn_when_adaptive_binarization_falls_back_to_otsu_for_a_small_image() {
    use tracing_subscriber::layer::SubscriberExt as _;

    let capture = EventCapture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());

    let small_dimension = ADAPTIVE_TILE_SIZE - 1;
    let config = ImagePreprocessingConfig {
        deskew: false,
        binarization_method: "adaptive".to_string(),
        ..Default::default()
    };
    let pix = Pix::from_raw_rgb(
        &vec![200u8; (small_dimension * small_dimension * 3) as usize],
        small_dimension as u32,
        small_dimension as u32,
    )
    .unwrap();

    let result = tracing::subscriber::with_default(subscriber, || preprocess_pix(pix, &config));

    assert!(result.is_ok(), "the fallback must still produce a usable image");
    let messages = warn_messages(&capture);
    assert!(
        messages
            .iter()
            .any(|message| message.contains("adaptive binarization") && message.contains("Otsu")),
        "expected a WARN naming the adaptive-to-Otsu fallback, got: {messages:?}"
    );
}

/// GH#1785: the same silent downgrade for `sauvola` on a small image.
#[test]
fn should_warn_when_sauvola_binarization_falls_back_to_otsu_for_a_small_image() {
    use tracing_subscriber::layer::SubscriberExt as _;

    let capture = EventCapture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());

    let small_dimension = SAUVOLA_WINDOW_HALF_SIZE * 2 + 2;
    let config = ImagePreprocessingConfig {
        deskew: false,
        binarization_method: "sauvola".to_string(),
        ..Default::default()
    };
    let pix = Pix::from_raw_rgb(
        &vec![200u8; (small_dimension * small_dimension * 3) as usize],
        small_dimension as u32,
        small_dimension as u32,
    )
    .unwrap();

    let result = tracing::subscriber::with_default(subscriber, || preprocess_pix(pix, &config));

    assert!(result.is_ok(), "the fallback must still produce a usable image");
    let messages = warn_messages(&capture);
    assert!(
        messages
            .iter()
            .any(|message| message.contains("Sauvola binarization") && message.contains("Otsu")),
        "expected a WARN naming the Sauvola-to-Otsu fallback, got: {messages:?}"
    );
}

/// Negative control for the two tests above: an image large enough for adaptive
/// binarization must NOT emit the fallback warning, proving the assertion is
/// actually sensitive to image size rather than passing unconditionally.
#[test]
fn should_not_warn_when_adaptive_binarization_succeeds_for_a_large_enough_image() {
    use tracing_subscriber::layer::SubscriberExt as _;

    let capture = EventCapture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());

    let large_dimension = ADAPTIVE_TILE_SIZE * 4;
    let config = ImagePreprocessingConfig {
        deskew: false,
        binarization_method: "adaptive".to_string(),
        ..Default::default()
    };
    let pix = Pix::from_raw_rgb(
        &vec![200u8; (large_dimension * large_dimension * 3) as usize],
        large_dimension as u32,
        large_dimension as u32,
    )
    .unwrap();

    let result = tracing::subscriber::with_default(subscriber, || preprocess_pix(pix, &config));

    assert!(result.is_ok());
    let messages = warn_messages(&capture);
    assert!(
        !messages.iter().any(|message| message.contains("falling back to Otsu")),
        "a large-enough image must not trigger the small-image fallback warning: {messages:?}"
    );
}

/// GH#1837: `normalize_shaded_rows` is silently inert when binarization is off and
/// `contrast_enhance` is on -- `preprocess_pix`'s non-binarized contrast arm drops the
/// normalized grayscale and reconverts from the original `pix`. The option must say so rather
/// than letting a caller believe it took effect.
#[test]
fn should_warn_when_normalize_shaded_rows_cannot_act_on_the_non_binarized_contrast_path() {
    use tracing_subscriber::layer::SubscriberExt as _;

    let capture = EventCapture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());

    let config = ImagePreprocessingConfig {
        deskew: false,
        binarization_method: "none".to_string(),
        contrast_enhance: true,
        normalize_shaded_rows: true,
        ..Default::default()
    };
    let pix = Pix::from_raw_rgb(&vec![200u8; 64 * 64 * 3], 64, 64).unwrap();

    let result = tracing::subscriber::with_default(subscriber, || preprocess_pix(pix, &config));

    assert!(
        result.is_ok(),
        "the inert combination must still produce a usable image"
    );
    let messages = warn_messages(&capture);
    assert!(
        messages
            .iter()
            .any(|message| message.contains("normalize_shaded_rows") && message.contains("no effect")),
        "expected a WARN naming the inert normalize_shaded_rows request, got: {messages:?}"
    );
}

/// Negative control for the test above, so a WARN emitted unconditionally would be caught: the
/// same option on the default (Otsu) path does act, and must stay quiet.
#[test]
fn should_not_warn_when_normalize_shaded_rows_runs_on_the_binarized_path() {
    use tracing_subscriber::layer::SubscriberExt as _;

    let capture = EventCapture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());

    let config = ImagePreprocessingConfig {
        deskew: false,
        normalize_shaded_rows: true,
        ..Default::default()
    };
    let pix = Pix::from_raw_rgb(&vec![200u8; 64 * 64 * 3], 64, 64).unwrap();

    let result = tracing::subscriber::with_default(subscriber, || preprocess_pix(pix, &config));

    assert!(result.is_ok());
    let messages = warn_messages(&capture);
    assert!(
        !messages.iter().any(|message| message.contains("normalize_shaded_rows")),
        "the binarized path does apply the option and must not report it as inert: {messages:?}"
    );
}

/// The predicate the WARN is driven by, across the four combinations that matter. Asserted
/// directly so the reporting condition is pinned independently of whether a given raster
/// happens to route through the arm in question.
#[test]
fn shaded_row_normalization_is_inert_only_without_binarization_and_with_contrast_enhance() {
    let inert = ImagePreprocessingConfig {
        binarization_method: "none".to_string(),
        contrast_enhance: true,
        normalize_shaded_rows: true,
        ..Default::default()
    };
    assert!(shaded_row_normalization_is_inert(&inert, false));
    // Binarized: the normalized grayscale survives into `processed`.
    assert!(!shaded_row_normalization_is_inert(&inert, true));
    // No contrast enhancement: the `should_invert`/passthrough arms keep `gray`.
    assert!(!shaded_row_normalization_is_inert(
        &ImagePreprocessingConfig {
            contrast_enhance: false,
            ..inert.clone()
        },
        false
    ));
    // Never requested at all: nothing to report.
    assert!(!shaded_row_normalization_is_inert(
        &ImagePreprocessingConfig {
            normalize_shaded_rows: false,
            ..inert
        },
        false
    ));
}
