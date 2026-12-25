//! `formula_model: vlm` through `recognize_pdf_formula_regions`, against a stub chat endpoint.
//! Pages are 612 x 792 rasters of a Letter page, so a pixel is a point (y down).

use super::FormulaContext;
use crate::core::config::LlmConfig;
use crate::core::config::layout::{FormulaModel, LayoutDetectionConfig};
use crate::layout::{BBox, DetectionResult, LayoutClass, LayoutDetection};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement, NATIVE_MATH_FORMULA_ATTRIBUTE};
use crate::types::{BoundingBox, Formula, LlmUsage};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The region every single-region test asks about, and its element's box in PDF points.
const REGION: (f32, f32, f32, f32) = (100.0, 100.0, 300.0, 140.0);
const REGION_PTS: BoundingBox = BoundingBox {
    x0: 100.0,
    y0: 652.0,
    x1: 300.0,
    y1: 692.0,
};

/// A blank Letter PDF of `pages` pages, so formula regions convert to points.
fn letter_pdf(pages: usize) -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let kids: Vec<Object> = (0..pages)
        .map(|_| {
            let content_id = document.add_object(Stream::new(dictionary! {}, Vec::new()));
            document
                .add_object(dictionary! {
                    "Type" => "Page",
                    "Parent" => pages_id,
                    "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                    "Resources" => dictionary! {},
                    "Contents" => content_id,
                })
                .into()
        })
        .collect();
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Count" => pages as i64, "Kids" => kids }),
    );
    let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("fixture PDF must serialize");
    bytes
}

fn chat_answer(content: &str, finish_reason: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "chatcmpl-test",
        "object": "chat.completion",
        "created": 0,
        "model": "openai/gpt-4o-mini",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": content },
            "finish_reason": finish_reason
        }],
        "usage": { "prompt_tokens": 10, "completion_tokens": 10, "total_tokens": 20 }
    })
}

/// A config no other test shares: the client cache would hand a matching config the client of an
/// earlier test, with a keep-alive connection to a mock server since recycled.
fn vlm_config(base_url: String) -> LlmConfig {
    static CONFIGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let config = CONFIGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    LlmConfig {
        model: format!("openai/formula-test-{config}"),
        api_key: Some("test-key".to_string()),
        base_url: Some(base_url),
        timeout_secs: Some(10),
        max_retries: Some(0),
        ..Default::default()
    }
}

fn formula_regions(boxes: &[(f32, f32, f32, f32)]) -> DetectionResult {
    let detections = boxes
        .iter()
        .map(|&(x1, y1, x2, y2)| LayoutDetection::new(LayoutClass::Formula, 0.9, BBox::new(x1, y1, x2, y2)))
        .collect();
    DetectionResult::new(612, 792, detections)
}

fn element(kind: ElementKind, text: &str, bbox: BoundingBox) -> InternalElement {
    let mut element = InternalElement::text(kind, text, 0).with_page(1);
    element.bbox = Some(bbox);
    element
}

/// Recognize `detections` on blank pages with `formula_model: vlm` asking `llm`.
async fn recognize(
    doc: Option<&mut InternalDocument>,
    formulas: &mut Vec<Formula>,
    pages: &[image::RgbImage],
    detections: &[DetectionResult],
    llm: &LlmConfig,
) -> Vec<LlmUsage> {
    let layout = LayoutDetectionConfig {
        formula_model: Some(FormulaModel::Vlm),
        ..Default::default()
    };
    let content = letter_pdf(pages.len());
    let context = FormulaContext {
        layout: std::borrow::Cow::Borrowed(&layout),
        model: layout.formula_model,
        vlm: Some(llm),
        content: &bytes::Bytes::copy_from_slice(&content),
        reopen: Default::default(),
        cancel_token: None,
    };
    let mut usage = Vec::new();
    super::recognize_pdf_formula_regions(doc, formulas, pages, detections, &context, &mut usage)
        .await
        .expect("recognition is not cancelled");
    usage
}

/// A refused answer turns its own element back into a paragraph even when an accepted formula is
/// inserted before it on the same page, which shifts its index.
#[tokio::test]
async fn a_refused_answer_demotes_its_own_element_past_an_inserted_one() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(chat_answer("x^{2}", "stop")))
        .mount(&server)
        .await;
    // The upper region pairs only with a side-channel formula, so its answer is inserted as a new
    // element above the lower region's, whose text layer the answer does not carry.
    let mut formulas = vec![Formula {
        latex: "x^{2}".to_string(),
        bbox: Some(REGION_PTS),
        page: Some(1),
    }];
    let mut doc = InternalDocument::default();
    let lower = BoundingBox {
        y0: 352.0,
        y1: 392.0,
        ..REGION_PTS
    };
    doc.elements.push(element(
        ElementKind::Formula,
        "Tolerance class P0 P6 bore diameter",
        lower,
    ));
    let detection = formula_regions(&[REGION, (100.0, 400.0, 300.0, 440.0)]);
    let llm = vlm_config(server.uri());
    recognize(
        Some(&mut doc),
        &mut formulas,
        &[image::RgbImage::new(612, 792)],
        &[detection],
        &llm,
    )
    .await;

    let elements: Vec<(ElementKind, &str)> = doc.elements.iter().map(|e| (e.kind, e.text.as_str())).collect();
    assert_eq!(
        elements,
        [
            (ElementKind::Formula, "x^{2}"),
            (ElementKind::Paragraph, "Tolerance class P0 P6 bore diameter"),
        ]
    );
}

/// The one region over a formula element holding `text_layer`, beside `paragraphs`, asked of a VLM
/// that answers `answer` and stops for `finish_reason`: the element after, as `(kind, text)`.
async fn recognize_one_formula(
    answer: &str,
    finish_reason: &str,
    text_layer: &str,
    paragraphs: &[(BoundingBox, &str)],
) -> (ElementKind, String) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(chat_answer(answer, finish_reason)))
        .mount(&server)
        .await;
    let mut doc = InternalDocument::default();
    doc.elements.push(element(ElementKind::Formula, text_layer, REGION_PTS));
    for &(bbox, text) in paragraphs {
        doc.elements.push(element(ElementKind::Paragraph, text, bbox));
    }
    let llm = vlm_config(server.uri());
    let pages = [image::RgbImage::new(612, 792)];
    recognize(
        Some(&mut doc),
        &mut Vec::new(),
        &pages,
        &[formula_regions(&[REGION])],
        &llm,
    )
    .await;

    let requests = server.received_requests().await.unwrap_or_default();
    assert_eq!(requests.len(), 1);
    // A formula crop goes with its task prompt at temperature 0, capped at the formula token limit.
    let sent: serde_json::Value = serde_json::from_slice(&requests[0].body).expect("a JSON request");
    assert!(sent.to_string().contains("Formula Recognition:"), "{sent}");
    assert_eq!(
        (&sent["temperature"], &sent["max_tokens"]),
        (&serde_json::json!(0.0), &serde_json::json!(1024))
    );
    let element = doc.elements.remove(0);
    (element.kind, element.text)
}

/// A glyph run with an inverted box (x0 > x1) inside the region is part of its text layer, so an
/// answer that needs its text replaces the formula; outside the region, it is not.
#[tokio::test]
async fn an_inverted_box_inside_the_region_counts_toward_the_text_layer() {
    let inverted = |y0, y1| BoundingBox {
        x0: 260.0,
        y0,
        x1: 200.0,
        y1,
    };
    let inside = [(inverted(655.0, 690.0), "x y z u v w")];
    let element = recognize_one_formula("S(1) = x y z u v w", "stop", "S (1)", &inside).await;
    assert_eq!(element, (ElementKind::Formula, "S(1) = x y z u v w".to_string()));

    let outside = [(inverted(500.0, 540.0), "x y z u v w")];
    let element = recognize_one_formula("S(1) = x y z u v w", "stop", "S (1)", &outside).await;
    assert_eq!(element, (ElementKind::Paragraph, "S (1)".to_string()));
}

/// An answer sharing 40% of its Latin letters and digits with the text layer replaces it: the bar is
/// low enough to admit a correct answer over a text layer that lost most of its glyphs.
#[tokio::test]
async fn an_answer_sharing_two_fifths_of_its_letters_replaces_the_text_layer() {
    let element = recognize_one_formula("a + b = x y z", "stop", "a b", &[]).await;
    assert_eq!(element, (ElementKind::Formula, "a + b = x y z".to_string()));
}

/// An answer cut off at the formula token cap replaces nothing, however well the part it reached
/// matches the text layer.
#[tokio::test]
async fn a_cut_off_formula_answer_keeps_the_text_layer() {
    let element = recognize_one_formula("a + b", "length", "a + b = c + d", &[]).await;
    assert_eq!(element, (ElementKind::Paragraph, "a + b = c + d".to_string()));
}

/// An answer's `\(...\)` delimiters come off like `$$...$$`, and an answer of delimiters alone is
/// refused even where the text layer has nothing to check it against.
#[tokio::test]
async fn a_formula_answer_loses_its_delimiters_and_one_of_delimiters_alone_is_refused() {
    let element = recognize_one_formula(r"\(x + y\)", "stop", "x + y", &[]).await;
    assert_eq!(element, (ElementKind::Formula, "x + y".to_string()));
    let element = recognize_one_formula("$$$$", "stop", "= + -", &[]).await;
    assert_eq!(element, (ElementKind::Paragraph, "= + -".to_string()));

    // A bare `$$` survives the strip; on an empty page the region has no text layer to refuse it.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(chat_answer("$$", "stop")))
        .expect(1)
        .mount(&server)
        .await;
    let (mut doc, mut formulas) = (InternalDocument::default(), Vec::new());
    let llm = vlm_config(server.uri());
    let pages = [image::RgbImage::new(612, 792)];
    recognize(
        Some(&mut doc),
        &mut formulas,
        &pages,
        &[formula_regions(&[REGION])],
        &llm,
    )
    .await;
    assert!(doc.elements.is_empty() && formulas.is_empty(), "{formulas:?}");
}

/// `formula_model: vlm` with no `ocr.vlm_config` is no formula model at all: no VLM to send a
/// crop to, and no paragraph split at formula regions. Disabled OCR, by `disable_ocr` or
/// `ocr.enabled = false`, skips only page OCR and leaves the model in effect.
#[test]
fn a_vlm_formula_model_is_in_effect_exactly_when_a_vlm_config_is_set() {
    use crate::core::config::{ExtractionConfig, OcrConfig};

    let layout = |formula_model| {
        Some(LayoutDetectionConfig {
            formula_model,
            ..Default::default()
        })
    };
    let with_vlm = ExtractionConfig {
        layout: layout(Some(FormulaModel::Vlm)),
        ocr: Some(OcrConfig {
            vlm_config: Some(LlmConfig::default()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let ocr_off = OcrConfig {
        enabled: false,
        ..with_vlm.ocr.clone().unwrap_or_default()
    };
    let in_effect = |config: &ExtractionConfig| {
        let shared_pdf = bytes::Bytes::copy_from_slice(&[]);
        let context = FormulaContext::new(config, &shared_pdf).expect("a layout config");
        assert_eq!(context.vlm.is_some(), context.model == Some(FormulaModel::Vlm));
        assert_eq!(super::formula_model_configured(config), context.model.is_some());
        assert_eq!(super::native_layout_readers_configured(config), context.model.is_some());
        super::formula_model_in_effect(config)
    };
    let unread = [
        ExtractionConfig {
            ocr: Some(OcrConfig::default()),
            ..with_vlm.clone()
        },
        ExtractionConfig {
            ocr: None,
            ..with_vlm.clone()
        },
        ExtractionConfig {
            layout: layout(None),
            ..with_vlm.clone()
        },
    ];
    for config in &unread {
        assert_eq!(in_effect(config), None);
    }
    let read = [
        with_vlm.clone(),
        ExtractionConfig {
            ocr_mode: crate::OcrMode::Disabled,
            ..with_vlm.clone()
        },
        ExtractionConfig {
            ocr: Some(ocr_off),
            ..with_vlm.clone()
        },
    ];
    for config in &read {
        assert_eq!(in_effect(config), Some(FormulaModel::Vlm));
    }
    let latex_ocr = ExtractionConfig {
        layout: layout(Some(FormulaModel::LatexOcr)),
        ocr_mode: crate::OcrMode::Disabled,
        ..with_vlm
    };
    assert_eq!(in_effect(&latex_ocr), Some(FormulaModel::LatexOcr));
}

/// Without `ocr.vlm_config` no VLM is asked, so a formula element keeps its text layer and its
/// kind, as without `formula_model`. With one, disabled OCR does not stop the VLM reading it.
#[tokio::test]
async fn a_formula_is_read_by_the_vlm_exactly_when_a_vlm_config_is_set() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(chat_answer("x^{2} + y^{2}", "stop")))
        .expect(1)
        .mount(&server)
        .await;
    let layout = Some(LayoutDetectionConfig {
        formula_model: Some(FormulaModel::Vlm),
        ..Default::default()
    });
    let ocr_disabled = crate::core::config::ExtractionConfig {
        layout: layout.clone(),
        ocr: Some(crate::core::config::OcrConfig {
            vlm_config: Some(vlm_config(server.uri())),
            ..Default::default()
        }),
        ocr_mode: crate::OcrMode::Disabled,
        ..Default::default()
    };
    let no_vlm_config = crate::core::config::ExtractionConfig {
        layout,
        ..Default::default()
    };
    let content = letter_pdf(1);
    for (config, read) in [(ocr_disabled, "x^{2} + y^{2}"), (no_vlm_config, "x 2 + y 2")] {
        let shared_pdf = bytes::Bytes::copy_from_slice(&content);
        let context = FormulaContext::new(&config, &shared_pdf).expect("a layout config");
        let mut doc = InternalDocument::default();
        doc.elements
            .push(element(ElementKind::Formula, "x 2 + y 2", REGION_PTS));
        let pages = [image::RgbImage::new(612, 792)];
        let detections = [formula_regions(&[REGION])];
        let mut usage = Vec::new();
        super::recognize_pdf_formula_regions(
            Some(&mut doc),
            &mut Vec::new(),
            &pages,
            &detections,
            &context,
            &mut usage,
        )
        .await
        .expect("recognition is not cancelled");

        let elements: Vec<(ElementKind, &str)> = doc.elements.iter().map(|e| (e.kind, e.text.as_str())).collect();
        assert_eq!(elements, [(ElementKind::Formula, read)]);
    }
}

/// A text layer from a font with no encoding (`=` as a Latin-1 fraction, the equation number's
/// brackets as eth and thorn) carries little of a right answer, which still replaces it.
#[tokio::test]
async fn a_formula_answer_replaces_a_garbled_text_layer() {
    let element = recognize_one_formula(r"\[F = ma\]", "stop", "F \u{bc} ma \u{f0}1:2\u{de}", &[]).await;
    assert_eq!(element, (ElementKind::Formula, "F = ma".to_string()));
}

/// A failed answer keeps a formula the native math rebuild wrote as TeX, and demotes one holding
/// a text layer's glyphs.
#[tokio::test]
async fn a_failed_answer_keeps_a_formula_the_native_math_rebuilt() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let mut doc = InternalDocument::default();
    let mut native = element(ElementKind::Formula, r"x^{2} + y^{2} = 1", REGION_PTS);
    native
        .attributes
        .get_or_insert_with(Default::default)
        .insert(NATIVE_MATH_FORMULA_ATTRIBUTE.to_string(), String::new());
    doc.elements.push(native);
    let glyphs = BoundingBox {
        y0: 352.0,
        y1: 392.0,
        ..REGION_PTS
    };
    doc.elements
        .push(element(ElementKind::Formula, "x 2 + y 2 = 1", glyphs));
    let detection = formula_regions(&[REGION, (100.0, 400.0, 300.0, 440.0)]);
    let llm = vlm_config(server.uri());
    recognize(
        Some(&mut doc),
        &mut Vec::new(),
        &[image::RgbImage::new(612, 792)],
        &[detection],
        &llm,
    )
    .await;

    let elements: Vec<(ElementKind, &str)> = doc.elements.iter().map(|e| (e.kind, e.text.as_str())).collect();
    assert_eq!(
        elements,
        [
            (ElementKind::Formula, r"x^{2} + y^{2} = 1"),
            (ElementKind::Paragraph, "x 2 + y 2 = 1"),
        ]
    );
}

/// A document's formula regions go to the VLM as one batch, and each page gets the answer to its
/// own crop past a page with none: the stub answers by the crop it is sent.
#[tokio::test]
async fn a_documents_formula_regions_go_as_one_batch_and_each_answer_reaches_its_page() {
    use base64::Engine;

    let page = |colour: [u8; 3]| image::RgbImage::from_pixel(612, 792, image::Rgb(colour));
    let pages = [page([200, 30, 30]), page([255, 255, 255]), page([30, 160, 30])];
    let server = MockServer::start().await;
    for (colour, answer) in [([200, 30, 30], "a^{2}"), ([30, 160, 30], "b^{2}")] {
        let crop = image::RgbImage::from_pixel(200, 40, image::Rgb(colour));
        let png = super::region_vlm::encode_region_png(0, &crop).expect("a crop encodes");
        Mock::given(method("POST"))
            .and(wiremock::matchers::body_string_contains(
                base64::engine::general_purpose::STANDARD.encode(png),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(chat_answer(answer, "stop")))
            .mount(&server)
            .await;
    }
    let detections = [
        formula_regions(&[REGION]),
        DetectionResult::new(612, 792, Vec::new()),
        formula_regions(&[REGION]),
    ];
    let llm = LlmConfig {
        max_concurrency: Some(2),
        ..vlm_config(server.uri())
    };
    // Without a global default, a callsite another thread reached first stays cached as never.
    crate::pdf::render::install_pdf_render_diagnostics();
    let log = tempfile::NamedTempFile::new().expect("a log file");
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter("warn,xberg::region_vlm=info")
        .with_writer(log.reopen().expect("the log reopens"))
        .with_ansi(false)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let mut formulas = Vec::new();
    recognize(None, &mut formulas, &pages, &detections, &llm).await;
    drop(guard);

    let found: Vec<(Option<u32>, &str)> = formulas.iter().map(|f| (f.page, f.latex.as_str())).collect();
    assert_eq!(found, [(Some(1), "a^{2}"), (Some(3), "b^{2}")]);
    let log = std::fs::read_to_string(log.path()).expect("the log reads");
    let batches: Vec<&str> = log.lines().filter(|line| line.contains("VLM batch")).collect();
    assert_eq!(batches.len(), 1, "{log}");
    assert!(
        batches[0].contains(" INFO xberg::region_vlm: VLM batch kind=\"formula\" requests=2 concurrency=2 "),
        "{log}"
    );
}

/// A VLM answer that drops the equation number gets it back from the element it replaces, but not
/// from a paragraph inside the region, which stays in the output with it.
#[tokio::test]
async fn a_dropped_equation_number_comes_back_from_the_replaced_element_only() {
    let answer = r"\[\phi(x)=x^{2},\]";
    let element = recognize_one_formula(answer, "stop", "\u{3c6}(x) = x 2 , (10)", &[]).await;
    assert_eq!(element, (ElementKind::Formula, r"\phi(x)=x^{2}, \tag{10}".to_string()));

    let number = BoundingBox {
        x0: 280.0,
        x1: 298.0,
        ..REGION_PTS
    };
    let element = recognize_one_formula(answer, "stop", "\u{3c6}(x) = x 2 ,", &[(number, "(10)")]).await;
    assert_eq!(element, (ElementKind::Formula, r"\phi(x)=x^{2},".to_string()));
}

/// A document whose formula request failed is not cached; one whose request was answered is.
#[tokio::test]
async fn a_failed_vlm_formula_request_is_not_cached() {
    use crate::core::extractor::cacheability::{can_publish_outer_result, scope};

    for (status, publishable) in [(500, false), (200, true)] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(status).set_body_json(chat_answer("x^{2}", "stop")))
            .expect(1)
            .mount(&server)
            .await;
        let mut doc = InternalDocument::default();
        doc.elements.push(element(ElementKind::Formula, "x 2", REGION_PTS));
        let llm = vlm_config(server.uri());
        let published = scope(async {
            recognize(
                Some(&mut doc),
                &mut Vec::new(),
                &[image::RgbImage::new(612, 792)],
                &[formula_regions(&[REGION])],
                &llm,
            )
            .await;
            can_publish_outer_result()
        })
        .await;
        assert_eq!(published, publishable, "status {status}");
    }
}

fn usage_entries(usage: &[LlmUsage]) -> Vec<(&str, Option<&str>, Option<u64>)> {
    usage
        .iter()
        .map(|usage| {
            (
                usage.source.as_str(),
                usage.finish_reason.as_deref(),
                usage.total_tokens,
            )
        })
        .collect()
}

/// Each formula request leaves one usage entry, an answer refused as cut off or a reply with no
/// content included.
#[tokio::test]
async fn every_formula_request_records_its_usage_even_when_the_answer_is_cut_off() {
    for (content, finish_reason, kind) in [
        (Some("x^{2}"), "stop", ElementKind::Formula),
        (Some("x^{2}"), "length", ElementKind::Paragraph),
        (None, "stop", ElementKind::Paragraph),
    ] {
        let mut answer = chat_answer("", finish_reason);
        answer["choices"][0]["message"]["content"] = serde_json::json!(content);
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .mount(&server)
            .await;
        let mut doc = InternalDocument::default();
        doc.elements.push(element(ElementKind::Formula, "x 2", REGION_PTS));
        let lower = BoundingBox {
            y0: 352.0,
            y1: 392.0,
            ..REGION_PTS
        };
        doc.elements.push(element(ElementKind::Formula, "x 2", lower));
        let detection = formula_regions(&[REGION, (100.0, 400.0, 300.0, 440.0)]);
        let llm = vlm_config(server.uri());

        let usage = recognize(
            Some(&mut doc),
            &mut Vec::new(),
            &[image::RgbImage::new(612, 792)],
            &[detection],
            &llm,
        )
        .await;

        let entry = ("vlm_formula", Some(finish_reason), Some(20));
        assert_eq!(usage_entries(&usage), [entry, entry]);
        let kinds: Vec<ElementKind> = doc.elements.iter().map(|element| element.kind).collect();
        assert_eq!(kinds, [kind, kind]);
    }
}

/// The native path appends formula usage to what the document already carries.
#[tokio::test]
async fn native_formula_recognition_appends_its_usage_to_the_documents() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(chat_answer("x^{2}", "stop")))
        .mount(&server)
        .await;
    let config = crate::core::config::ExtractionConfig {
        layout: Some(LayoutDetectionConfig {
            formula_model: Some(FormulaModel::Vlm),
            ..Default::default()
        }),
        ocr: Some(crate::core::config::OcrConfig {
            vlm_config: Some(vlm_config(server.uri())),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut doc = InternalDocument {
        llm_usage: Some(vec![LlmUsage {
            source: "vlm_ocr".to_string(),
            ..Default::default()
        }]),
        ..Default::default()
    };
    doc.elements.push(element(ElementKind::Formula, "x 2", REGION_PTS));
    let pages = [std::sync::Arc::new(image::RgbImage::new(612, 792))];
    let detections = [formula_regions(&[REGION])];

    super::native_finalize::recognize_native_formulas(
        &mut doc,
        &config,
        &bytes::Bytes::from(letter_pdf(1)),
        Some((&pages[..], &detections[..])),
        &mut None,
        None,
    )
    .await
    .expect("recognition is not cancelled");

    let usage = doc.llm_usage.expect("llm usage");
    assert_eq!(
        usage_entries(&usage),
        [("vlm_ocr", None, None), ("vlm_formula", Some("stop"), Some(20))]
    );
}

/// Returns a page of prose with no usage of its own.
struct ProseBackend;

const PROSE_BACKEND: &str = "formula-usage-prose-backend";

impl crate::plugins::Plugin for ProseBackend {
    fn name(&self) -> &str {
        PROSE_BACKEND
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

#[async_trait::async_trait]
impl crate::plugins::OcrBackend for ProseBackend {
    fn backend_type(&self) -> crate::plugins::OcrBackendType {
        crate::plugins::OcrBackendType::Custom
    }

    fn supports_language(&self, _: &str) -> bool {
        true
    }

    async fn process_image(
        &self,
        _: &[u8],
        _: &crate::core::config::OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        Ok(crate::types::ExtractedDocument {
            content: "One line of plain prose on the page.".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        })
    }
}

/// The whole-document OCR read returns the usage of its formula requests, on the single-backend
/// route and on an explicit pipeline.
#[tokio::test]
#[serial_test::serial]
async fn a_whole_document_ocr_read_returns_the_usage_of_its_formula_requests() {
    use crate::core::config::{ExtractionConfig, OcrConfig, OcrPipelineConfig, OcrPipelineStage};

    crate::plugins::register_ocr_backend(std::sync::Arc::new(ProseBackend)).expect("the backend registers");
    let pipeline = OcrPipelineConfig {
        stages: vec![OcrPipelineStage {
            backend: PROSE_BACKEND.to_string(),
            ..Default::default()
        }],
        quality_thresholds: Default::default(),
    };
    for pipeline in [None, Some(pipeline)] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(chat_answer("x^{2}", "stop")))
            .expect(1)
            .mount(&server)
            .await;
        let config = ExtractionConfig {
            use_cache: false,
            layout: Some(LayoutDetectionConfig {
                formula_model: Some(FormulaModel::Vlm),
                ..Default::default()
            }),
            ocr: Some(OcrConfig {
                backend: PROSE_BACKEND.to_string(),
                pipeline,
                vlm_config: Some(vlm_config(server.uri())),
                ..Default::default()
            }),
            ..Default::default()
        };

        let read = super::run_ocr_with_layout_pages(
            &bytes::Bytes::from(letter_pdf(1)),
            &config,
            None,
            super::PageOcrLayoutContext {
                pages: None,
                hints: None,
                rendered_layout_pages: vec![true],
            },
            Some(vec![std::sync::Arc::new(image::RgbImage::new(612, 792))]),
            Some(vec![formula_regions(&[REGION])]),
            None,
        )
        .await
        .unwrap_or_else(|failed| panic!("OCR failed: {}", failed.error));

        assert_eq!(usage_entries(&read.4), [("vlm_formula", Some("stop"), Some(20))]);
    }
    crate::plugins::unregister_ocr_backend(PROSE_BACKEND).expect("the backend unregisters");
}
