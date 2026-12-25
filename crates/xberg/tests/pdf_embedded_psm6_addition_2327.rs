#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

extern crate xberg;

use lopdf::{Document, Object, dictionary};
use xberg::core::config::{ExtractInput, OutputFormat};

#[path = "embedded_psm6_2327/fixture.rs"]
mod fixture;
use fixture::*;

#[tokio::test]
async fn explicit_psm6_adds_only_the_missing_embedded_line() {
    use sha2::{Digest, Sha256};
    assert_eq!(
        hex::encode(Sha256::digest(IMAGE)),
        "04c680cdd7c95eb6ca7df11a60c93b07d6b902306d6b658c37c0b5a44b74821f"
    );
    let result = extract(panel_pdf(false, false), &config(6, false)).await;
    let [image] = result.images.as_deref().expect("retained images") else {
        panic!("expected exactly one retained image");
    };
    let original = image.ocr_result.as_ref().expect("original nested OCR");
    assert_eq!(original.content, format!("{FIRST}\n{LAST}"));
    assert_eq!(original.metadata.additional.get("psm"), Some(&serde_json::json!("6")));
    assert!(original.tables.is_empty());
    assert!(original.ocr_elements.is_none());
    let [page] = result.pages.as_deref().expect("tracked page") else {
        panic!("expected one page");
    };
    assert_eq!(page.page_number, 1);
    let expected = format!(
        "{} {} {}\n\n{}\n\n{FIRST} {MISSING} {LAST}\n",
        NATIVE[0], NATIVE[1], NATIVE[2], NATIVE[3]
    );
    assert_eq!(result.content, expected);
    assert_eq!(page.content, expected);
    let mut automatic = config(6, false);
    automatic.images = None;
    let ordinary = extract(panel_pdf(false, false), &automatic).await;
    assert_eq!(ordinary.content, expected);
    assert_eq!(ordinary.pages.as_deref().unwrap()[0].content, expected);

    let mut placeholders = config(6, false);
    placeholders.images.as_mut().unwrap().inject_placeholders = true;
    let untouched = extract(panel_pdf(false, false), &placeholders).await;
    assert!(!untouched.content.contains(MISSING));
    assert_eq!(
        serde_json::to_value(original).unwrap(),
        serde_json::to_value(untouched.images.as_deref().unwrap()[0].ocr_result.as_ref().unwrap()).unwrap()
    );
}

#[tokio::test]
async fn omitted_psm_keeps_actual_psm3_and_adds_only_the_missing_embedded_line() {
    let mut reference_config = config(None, false);
    reference_config.images.as_mut().unwrap().inject_placeholders = true;
    let reference = extract(panel_pdf(false, false), &reference_config).await;
    let [reference_image] = reference.images.as_deref().unwrap() else {
        panic!("one reference image")
    };
    let reference_nested = reference_image.ocr_result.as_ref().unwrap();
    assert_eq!(reference_nested.content, format!("{FIRST}\n\n{LAST}"));
    assert_eq!(
        reference_nested.metadata.additional.get("psm"),
        Some(&serde_json::json!("3"))
    );
    assert!(!reference.content.contains(MISSING));

    let result = extract(panel_pdf(false, false), &config(None, false)).await;
    let [image] = result.images.as_deref().unwrap() else {
        panic!("one retained image")
    };
    let nested = image.ocr_result.as_ref().expect("original nested OCR");
    assert_eq!(
        serde_json::to_value(nested).unwrap(),
        serde_json::to_value(reference_nested).unwrap()
    );
    let [page] = result.pages.as_deref().unwrap() else {
        panic!("one extracted page")
    };
    assert_eq!(page.page_number, 1);
    let expected = format!(
        "{} {} {}\n\n{}\n\n{FIRST} {MISSING} {LAST}\n",
        NATIVE[0], NATIVE[1], NATIVE[2], NATIVE[3]
    );
    assert_eq!(
        result.content, expected,
        "recover the literal missing line under actual PSM 3"
    );
    assert_eq!(page.content, expected);
}

fn reencode_panel_with_png_up_predictor(ordinary_pdf: &[u8]) -> Vec<u8> {
    let mut predictor_pdf = Document::load_mem(ordinary_pdf).unwrap();
    let panel = predictor_pdf
        .objects
        .values_mut()
        .filter_map(|object| object.as_stream_mut().ok())
        .find(|stream| stream.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image"))
        .expect("find the single synthetic panel");
    let raster = image::load_from_memory(IMAGE).unwrap().into_rgb8();
    let row_bytes = raster.width() as usize * 3;
    let mut previous = vec![0; row_bytes];
    let mut tagged = Vec::new();
    for row in raster.as_raw().chunks_exact(row_bytes) {
        tagged.push(2);
        tagged.extend(
            row.iter()
                .zip(&previous)
                .map(|(sample, above)| sample.wrapping_sub(*above)),
        );
        previous.copy_from_slice(row);
    }
    panel.dict.remove(b"Filter");
    panel.set_content(tagged);
    panel.compress().unwrap();
    assert_eq!(
        panel.dict.get(b"Filter").and_then(Object::as_name).unwrap(),
        b"FlateDecode"
    );
    panel.dict.set(
        "DecodeParms",
        dictionary! { "Predictor" => 12, "Columns" => 612, "Colors" => 3, "BitsPerComponent" => 8 },
    );
    let mut bytes = Vec::new();
    predictor_pdf.save_to(&mut bytes).unwrap();
    bytes
}

#[tokio::test]
async fn png_predictor_panel_recovers_missing_line_without_changing_primary_ocr() {
    let ordinary_pdf = panel_pdf(false, false);
    let predictor_pdf = reencode_panel_with_png_up_predictor(&ordinary_pdf);
    let config = config(None, false);
    let ordinary = extract(ordinary_pdf, &config).await;
    let predicted = extract(predictor_pdf, &config).await;
    let [ordinary_image] = ordinary.images.as_deref().unwrap() else {
        panic!("one ordinary panel");
    };
    let [predicted_image] = predicted.images.as_deref().unwrap() else {
        panic!("one predictor panel");
    };
    assert_eq!(ordinary_image.data, predicted_image.data);
    assert_eq!(
        serde_json::to_value(&ordinary_image.ocr_result).unwrap(),
        serde_json::to_value(&predicted_image.ocr_result).unwrap()
    );
    let expected = format!(
        "{} {} {}\n\n{}\n\n{FIRST} {MISSING} {LAST}\n",
        NATIVE[0], NATIVE[1], NATIVE[2], NATIVE[3]
    );
    assert_eq!(ordinary.content, expected);
    assert_eq!(predicted.content, expected);
    assert_eq!(predicted.pages.as_deref().unwrap()[0].content, expected);
}

#[tokio::test]
async fn embedded_line_recovery_leaves_other_modes_and_unproved_placements_untouched() {
    for (psm, late, duplicate) in [(11, false, false), (6, true, false), (6, false, true)] {
        let result = extract(panel_pdf(late, duplicate), &config(psm, false)).await;
        assert_eq!(result.images.as_ref().unwrap().len(), if duplicate { 2 } else { 1 });
        assert!(
            !result.content.contains(MISSING),
            "psm={psm} late={late} duplicate={duplicate}"
        );
        if late {
            assert!(result.content.contains("Inspection overlay"));
        }
    }
}

#[tokio::test]
async fn uri_recovery_keeps_the_nested_result_with_or_without_extraction_cache() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("embedded-panel.pdf");
    std::fs::write(&path, panel_pdf(false, false)).unwrap();
    let uri = ExtractInput::from_uri(path.to_string_lossy().into_owned());
    let enabled = extract_input(uri.clone(), &config(6, false)).await;
    let cached = extract_input(uri, &config(6, true)).await;
    assert_eq!(enabled.content.matches(MISSING).count(), 1);
    assert_eq!(enabled.pages.as_ref().unwrap()[0].content.matches(MISSING).count(), 1);
    assert_eq!(cached.content, enabled.content);
    assert_eq!(
        cached.pages.as_ref().unwrap()[0].content,
        enabled.pages.as_ref().unwrap()[0].content
    );
    assert_eq!(
        serde_json::to_value(enabled.images.as_deref().unwrap()[0].ocr_result.as_ref().unwrap()).unwrap(),
        serde_json::to_value(cached.images.as_deref().unwrap()[0].ocr_result.as_ref().unwrap()).unwrap()
    );
}

#[tokio::test]
async fn explicit_decode_remains_outside_the_pixel_proof() {
    let result = extract(panel_pdf_with_decode(false, false, true), &config(6, false)).await;
    assert!(!result.content.contains(MISSING));
    let image = &result.images.as_deref().unwrap()[0];
    assert_eq!(image.ocr_result.as_ref().unwrap().content, format!("{FIRST}\n{LAST}"));
}

/// Issue #4948: the faint middle line is recovered in every structured output
/// format, not only plain text, and the surrounding native paragraphs stay intact.
#[tokio::test]
async fn faint_line_recovers_in_markdown_html_and_djot_output() {
    for output_format in [OutputFormat::Markdown, OutputFormat::Html, OutputFormat::Djot] {
        let mut config = config(None, false);
        config.output_format = output_format.clone();
        let result = extract(panel_pdf(false, false), &config).await;
        assert!(
            result.content.contains(MISSING),
            "{output_format:?} lost the recovered line: {}",
            result.content
        );
        for line in NATIVE {
            assert!(
                result.content.contains(line),
                "{output_format:?} lost native line {line:?}: {}",
                result.content
            );
        }
        let [page] = result.pages.as_deref().expect("tracked page") else {
            panic!("expected one page");
        };
        assert!(page.content.contains(MISSING), "{output_format:?} page lost the line");
    }
}

/// The strong lines of the panel: the baseline of each on the page, and where each word starts in the picture.
const STRONG_LINES: [(&str, u32, &[u32]); 2] = [
    (FIRST, 314, &[55, 121, 216, 284, 317, 399, 428]),
    (LAST, 250, &[56, 122, 147, 245, 271, 328]),
];

/// The panel over a text layer that holds its two strong lines, each word at its place, and not the faint line.
fn panel_over_its_strong_lines() -> Vec<u8> {
    let mut pdf = Document::load_mem(&panel_pdf(false, false)).unwrap();
    let page = *pdf.get_pages().get(&1).unwrap();
    let mut drawing = Vec::new();
    for (line, baseline, starts) in STRONG_LINES {
        assert_eq!(line.split(' ').count(), starts.len());
        for (word, start) in line.split(' ').zip(starts) {
            drawing.extend(format!("BT /F1 17 Tf 1.1 0 0 1 {start} {baseline} Tm ({word}) Tj ET\n").into_bytes());
        }
    }
    drawing.extend(pdf.get_page_content(page));
    pdf.change_page_content(page, drawing).unwrap();
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    bytes
}

/// The page prints the strong lines from its text layer, and only the picture holds the faint line.
#[tokio::test]
async fn a_faint_line_recovers_once_beside_the_lines_that_the_layer_prints() {
    let mut wrong = Vec::new();
    for output_format in [
        OutputFormat::Markdown,
        OutputFormat::Plain,
        OutputFormat::Html,
        OutputFormat::Djot,
    ] {
        let mut config = config(None, false);
        config.output_format = output_format.clone();
        let result = extract(panel_over_its_strong_lines(), &config).await;
        let [page] = result.pages.as_deref().expect("tracked page") else {
            panic!("expected one page");
        };
        for (place, content) in [("document", &result.content), ("page", &page.content)] {
            let text = content.split_whitespace().collect::<Vec<_>>().join(" ");
            for line in [FIRST, MISSING, LAST].into_iter().chain(NATIVE) {
                let count = text.matches(line).count();
                if count != 1 {
                    wrong.push(format!("{output_format:?} {place}: {count} times {line:?} in {text:?}"));
                }
            }
        }
        let [image] = result.images.as_deref().expect("retained image") else {
            panic!("expected one image");
        };
        let read = &image.ocr_result.as_ref().expect("read of the panel").content;
        if !read.contains(FIRST) || !read.contains(LAST) {
            wrong.push(format!(
                "{output_format:?}: the picture lost a part of its read: {read:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The text layer holds a line under the panel that shares words with the panel's faint line.
#[tokio::test]
async fn a_recovered_line_keeps_the_words_that_the_layer_holds_under_the_panel() {
    let mut pdf = Document::load_mem(&panel_pdf(false, false)).unwrap();
    let page = *pdf.get_pages().get(&1).unwrap();
    let mut drawing = b"BT /F1 12 Tf 1 0 0 1 72 60 Tm (Monday service notes) Tj ET\n".to_vec();
    drawing.extend(pdf.get_page_content(page));
    pdf.change_page_content(page, drawing).unwrap();
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();

    let mut plain = config(6, false);
    plain.output_format = xberg::core::config::OutputFormat::Plain;
    let result = extract(bytes, &plain).await;
    for line in [FIRST, MISSING, LAST, "Monday service notes"] {
        assert_eq!(
            result.content.matches(line).count(),
            1,
            "{line:?} in {:?}",
            result.content
        );
    }
}
