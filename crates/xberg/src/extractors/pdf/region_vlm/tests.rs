use super::replace_tests::{chat_answer, fallback_plan, table_region_llm_config};
use super::*;
use crate::layout::{BBox, LayoutClass};
use crate::pdf::structure::types::LayoutHintClass;

fn make_hint(class: LayoutHintClass, confidence: f32) -> LayoutHint {
    LayoutHint {
        class_name: class,
        confidence,
        left: 50.0,
        bottom: 600.0,
        right: 400.0,
        top: 750.0,
    }
}

#[test]
fn test_low_confidence_hints_are_skipped() {
    let hint = make_hint(LayoutHintClass::Picture, 0.3);
    assert!(hint.confidence < MIN_REGION_CONFIDENCE);
}

#[test]
fn should_skip_hints_with_dedicated_classical_handling() {
    let classically_handled = [
        LayoutHintClass::Text,
        LayoutHintClass::SectionHeader,
        LayoutHintClass::Title,
        LayoutHintClass::PageHeader,
        LayoutHintClass::PageFooter,
        LayoutHintClass::Caption,
        LayoutHintClass::Code,
        LayoutHintClass::Formula,
        LayoutHintClass::Footnote,
        LayoutHintClass::ListItem,
        LayoutHintClass::Form,
        LayoutHintClass::KeyValueRegion,
        LayoutHintClass::DocumentIndex,
    ];
    for class in classically_handled {
        assert_eq!(
            region_kind_for_hint(class),
            None,
            "{class:?} must not be routed to the VLM"
        );
    }
}

#[test]
fn should_route_dense_table_hint_to_dense_table_region_kind() {
    assert_eq!(
        region_kind_for_hint(LayoutHintClass::Table),
        Some(RegionKind::DenseTable)
    );
}

#[test]
fn should_route_other_hint_to_complex_layout_region_kind() {
    assert_eq!(
        region_kind_for_hint(LayoutHintClass::Other),
        Some(RegionKind::ComplexLayout)
    );
}

#[test]
fn should_route_picture_hint_to_figure_region_kind() {
    assert_eq!(region_kind_for_hint(LayoutHintClass::Picture), Some(RegionKind::Figure));
}

#[test]
fn should_crop_the_pixel_detection_not_the_pdf_space_hint() {
    // US Letter (612x792 pt) rendered at 150 dpi.
    let page_image = image::RgbImage::new(1_275, 1_650);
    let det = LayoutDetection::new(LayoutClass::Table, 0.9, BBox::new(100.0, 200.0, 700.0, 500.0));
    let hint = LayoutHint {
        class_name: LayoutHintClass::Table,
        confidence: 0.9,
        left: 48.0,
        bottom: 552.0,
        right: 336.0,
        top: 696.0,
    };

    let llm = LlmConfig::default();
    let (kind, prompt, rect) = region_crop(0, &page_image, &hint, &det, &fallback_plan(&llm, None))
        .expect("confident table region should be cropped");
    assert_eq!(kind, RegionKind::DenseTable);
    assert_eq!(prompt, None);
    assert_eq!(rect, (100, 200, 600, 300));
}

#[test]
fn should_skip_detection_boxes_that_clamp_to_nothing() {
    let page_image = image::RgbImage::new(1_275, 1_650);
    let hint = make_hint(LayoutHintClass::Table, 0.9);
    let llm = LlmConfig::default();
    for bbox in [
        BBox::new(100.0, 200.0, 100.0, 500.0),
        BBox::new(-500.0, -500.0, -100.0, -100.0),
    ] {
        let det = LayoutDetection::new(LayoutClass::Table, 0.9, bbox);
        assert!(region_crop(0, &page_image, &hint, &det, &fallback_plan(&llm, None)).is_none());
    }
}

#[test]
fn should_skip_page_when_hint_and_detection_counts_disagree() {
    let hints = [make_hint(LayoutHintClass::Table, 0.9)];
    let det = LayoutDetection::new(LayoutClass::Table, 0.9, BBox::new(100.0, 200.0, 700.0, 500.0));

    assert!(paired_detections(0, &hints, &DetectionResult::new(1_275, 1_650, vec![])).is_none());
    assert!(
        paired_detections(
            0,
            &hints,
            &DetectionResult::new(1_275, 1_650, vec![det.clone(), det.clone()])
        )
        .is_none()
    );
    assert_eq!(
        paired_detections(0, &hints, &DetectionResult::new(1_275, 1_650, vec![det])).map(<[_]>::len),
        Some(1)
    );
}

fn plan_config(
    vlm_regions: Option<VlmRegionConfig>,
    vlm_fallback: VlmFallbackPolicy,
    vlm_config: Option<LlmConfig>,
) -> ExtractionConfig {
    ExtractionConfig {
        ocr: Some(crate::core::config::OcrConfig {
            vlm_config,
            vlm_fallback,
            ..Default::default()
        }),
        layout: Some(crate::core::config::LayoutDetectionConfig {
            vlm_regions,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// How the plan routes a table, a picture and an unclassified region.
fn routes(config: &ExtractionConfig) -> [Option<(RegionKind, Option<&str>)>; 3] {
    let plan = region_plan(config).expect("a VLM is configured");
    [LayoutHintClass::Table, LayoutHintClass::Picture, LayoutHintClass::Other].map(|class| plan.route(class))
}

#[test]
fn region_plan_selects_by_vlm_regions_over_vlm_fallback() {
    let tables_only = [Some((RegionKind::DenseTable, Some(DEFAULT_TABLE_PROMPT))), None, None];
    let vlm = Some(LlmConfig::default());

    let regions_only = plan_config(
        Some(VlmRegionConfig::default()),
        VlmFallbackPolicy::Disabled,
        vlm.clone(),
    );
    assert_eq!(routes(&regions_only), tables_only);

    let fallback_only = plan_config(None, VlmFallbackPolicy::Always, vlm.clone());
    assert_eq!(
        routes(&fallback_only),
        [
            Some((RegionKind::DenseTable, None)),
            Some((RegionKind::Figure, None)),
            Some((RegionKind::ComplexLayout, None)),
        ]
    );

    let both = plan_config(Some(VlmRegionConfig::default()), VlmFallbackPolicy::Always, vlm.clone());
    assert_eq!(routes(&both), tables_only);

    let figures = plan_config(
        Some(VlmRegionConfig {
            tables: false,
            figures: true,
            table_prompt: Some("Tables:".to_string()),
            ..VlmRegionConfig::default()
        }),
        VlmFallbackPolicy::Disabled,
        vlm.clone(),
    );
    assert_eq!(routes(&figures), [None, Some((RegionKind::Figure, None)), None]);

    let no_vlm = plan_config(Some(VlmRegionConfig::default()), VlmFallbackPolicy::Always, None);
    assert!(region_plan(&no_vlm).is_none());
    assert!(region_plan(&plan_config(None, VlmFallbackPolicy::Disabled, vlm)).is_none());
}

/// Disabling OCR, by `disable_ocr` or `ocr.enabled = false`, skips page OCR only: region reads
/// configured with a VLM are still planned.
#[test]
fn region_plan_is_built_while_ocr_is_disabled() {
    for regions in [Some(VlmRegionConfig::default()), None] {
        let mut config = plan_config(regions, VlmFallbackPolicy::Always, Some(LlmConfig::default()));
        config.ocr_mode = crate::OcrMode::Disabled;
        assert!(region_plan(&config).is_some());
        config.ocr_mode = crate::OcrMode::Auto;
        if let Some(ocr) = config.ocr.as_mut() {
            ocr.enabled = false;
        }
        assert!(region_plan(&config).is_some());
    }
}

/// A `vlm_regions` block that routes neither tables nor figures plans nothing, so no raster is made
/// for it, whatever `vlm_fallback` says: `vlm_regions` replaces its selection.
#[test]
fn region_plan_is_none_when_vlm_regions_routes_nothing() {
    let nothing = VlmRegionConfig {
        tables: false,
        figures: false,
        ..VlmRegionConfig::default()
    };
    for fallback in [VlmFallbackPolicy::Disabled, VlmFallbackPolicy::Always] {
        let config = plan_config(Some(nothing.clone()), fallback, Some(LlmConfig::default()));
        assert!(region_plan(&config).is_none());
    }
}

/// `vlm_regions` reads are primary: only `vlm_fallback`'s selection draws from the escalation budget.
#[test]
fn only_vlm_fallback_regions_draw_from_the_escalation_budget() {
    let escalating = |vlm_regions| {
        let mut config = plan_config(
            vlm_regions,
            VlmFallbackPolicy::OnLowQuality { quality_threshold: 0.6 },
            Some(LlmConfig::default()),
        );
        if let Some(ocr) = config.ocr.as_mut() {
            ocr.backend = "tesseract".into();
            ocr.vlm_escalation_max_pages = Some(0);
        }
        super::super::ocr::with_document_vlm_escalation_budget(&config).into_owned()
    };
    let fallback = escalating(None);
    assert!(region_plan(&fallback).expect("vlm_fallback routes").budget.is_some());
    let regions = escalating(Some(VlmRegionConfig::default()));
    assert!(region_plan(&regions).expect("vlm_regions routes").budget.is_none());
}

/// A task prompt goes at temperature 0; a figure keeps xberg's descriptive prompt and the user's temperature.
#[tokio::test]
async fn only_task_prompt_requests_go_at_temperature_zero() {
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(chat_answer("answer")))
        .mount(&server)
        .await;
    let boxes = [
        BBox::new(100.0, 100.0, 1_100.0, 600.0),
        BBox::new(100.0, 800.0, 1_100.0, 1_400.0),
    ];
    let detection = DetectionResult::new(
        1_275,
        1_650,
        vec![
            LayoutDetection::new(LayoutClass::Picture, 0.9, boxes[0]),
            LayoutDetection::new(LayoutClass::Table, 0.9, boxes[1]),
        ],
    );
    let llm = LlmConfig {
        temperature: Some(0.7),
        ..table_region_llm_config(server.uri())
    };
    let regions = VlmRegionConfig {
        figures: true,
        ..VlmRegionConfig::default()
    };
    extract_vlm_regions(
        &[std::sync::Arc::new(image::RgbImage::new(1_275, 1_650))],
        &[vec![
            make_hint(LayoutHintClass::Picture, 0.9),
            make_hint(LayoutHintClass::Table, 0.9),
        ]],
        &[detection],
        &RegionPlan {
            llm: &llm,
            regions: Some(&regions),
            budget: None,
        },
    )
    .await;

    let mut sent: Vec<(bool, serde_json::Value)> = server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .map(|request| {
            let body: serde_json::Value = serde_json::from_slice(&request.body).expect("a JSON request");
            (
                body.to_string().contains(DEFAULT_TABLE_PROMPT),
                body["temperature"].clone(),
            )
        })
        .collect();
    sent.sort_by_key(|(table, _)| *table);
    assert_eq!(sent, [(false, serde_json::json!(0.7)), (true, serde_json::json!(0.0))]);
}

#[test]
fn only_an_otsl_answer_is_written_as_a_gfm_table() {
    assert_eq!(
        otsl_table_markdown(r"<fcel>Size<fcel>Load\n(kN)<nl><fcel>M6<ecel><nl><fcel>M8<lcel><nl>").as_deref(),
        Some("| Size | Load \\(kN\\) |\n| --- | --- |\n| M6 |  |\n| M8 | M8 |\n")
    );
    assert_eq!(otsl_table_markdown("| a | b |\n|---|---|\n| 1 | 2 |"), None);
    assert_eq!(
        otsl_table_markdown("| Token | Meaning |\n| --- | --- |\n| `<fcel>` | Cell |"),
        None
    );
    assert_eq!(otsl_table_markdown("no table here"), None);
}

#[test]
fn finish_region_writes_only_a_table_answer_in_otsl_as_a_gfm_table() {
    let hint = make_hint(LayoutHintClass::Table, 0.9);
    let otsl = " <fcel>a<fcel>b<nl><fcel>1<fcel>2<nl>\n";
    let table = finish_region(0, &hint, RegionKind::DenseTable, Ok(otsl.to_string())).expect("the answer is kept");
    assert_eq!(table.markdown, "| a | b |\n| --- | --- |\n| 1 | 2 |\n");
    let figure = finish_region(0, &hint, RegionKind::Figure, Ok(otsl.to_string())).expect("the answer is kept");
    assert_eq!(figure.markdown, otsl.trim());
}

/// An OTSL cell reaches the document's table as written, whatever Markdown its text would make.
#[test]
fn otsl_cells_reach_the_table_as_written() {
    let written = [
        "--", "...", "\"q\"", "it's", "x^2^", "H~2~O", "*a*", "_a_", "~~a~~", r"a\_b", r"a\b", "a|b", r"a\|b", "[[a]]",
        "[^1]", "[a](b)", "`a`", "<b>a</b>", "&amp;", "&lt;", r"$\|x\|$", r"\(a_b\)",
    ];
    let otsl: String = std::iter::once("<fcel>Cell<nl>".to_string())
        .chain(written.iter().map(|cell| format!("<fcel>{cell}<nl>")))
        .collect();
    let expected: Vec<String> = crate::extraction::doctags::otsl_table_cells(&otsl)
        .expect("the answer is OTSL")
        .into_iter()
        .flatten()
        .map(|cell| clean_otsl_cell(&cell))
        .collect();
    let hint = make_hint(LayoutHintClass::Table, 0.9);
    let result = finish_region(0, &hint, RegionKind::DenseTable, Ok(otsl)).expect("the answer is kept");
    let mut document = InternalDocument::new("pdf");
    inject_region_results(&mut document, vec![result], None);

    let [table] = document.tables.as_slice() else {
        panic!("one table, got {:?}", document.tables);
    };
    let cells: Vec<&str> = table.cells.iter().flatten().map(String::as_str).collect();
    let differing: Vec<(&str, &str)> = expected
        .iter()
        .zip(&cells)
        .filter(|(expected, cell)| expected.as_str() != **cell)
        .map(|(expected, cell)| (expected.as_str(), *cell))
        .collect();
    assert_eq!(differing, [], "(written, in the table)");
    assert_eq!(cells.len(), expected.len());
}

/// A `\n` opens a LaTeX command only inside `\(...\)` math; outside it is a line break, as a `<br>` is.
#[test]
fn otsl_cells_lose_line_breaks_but_keep_latex_commands_in_math() {
    assert_eq!(clean_otsl_cell(r"Nominal bore\nd\n(mm)"), "Nominal bore d (mm)");
    assert_eq!(clean_otsl_cell(r"Row\neq\nu\nnot"), "Row eq u not");
    assert_eq!(
        clean_otsl_cell(r"\(\nabla d_{mp}\neq \nu\)\nend"),
        r"$\nabla d_{mp}\neq \nu$ end"
    );
    assert_eq!(
        clean_otsl_cell("North<br>America<BR />West<br/>a<b>x</b> 1<2"),
        "North America West a<b>x</b> 1<2"
    );
    assert_eq!(clean_otsl_cell(r"a\)b"), r"a\)b");
    assert_eq!(clean_otsl_cell(r"\(a\(b\)c\)"), r"$a\(b$c\)");
}

/// The first request answers last, so an answer filed by completion order would land in the wrong slot.
#[tokio::test]
async fn ask_vlm_many_returns_answers_in_input_order_with_a_failure_in_its_own_slot() {
    use wiremock::matchers::{body_string_contains, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let delayed = ResponseTemplate::new(200)
        .set_body_json(chat_answer("one"))
        .set_delay(std::time::Duration::from_millis(300));
    for (prompt, response) in [
        ("ask-one", delayed),
        ("ask-two", ResponseTemplate::new(500)),
        (
            "ask-three",
            ResponseTemplate::new(200).set_body_json(chat_answer("three")),
        ),
    ] {
        Mock::given(method("POST"))
            .and(body_string_contains(prompt))
            .respond_with(response)
            .mount(&server)
            .await;
    }
    let png = encode_region_png(0, &image::RgbImage::new(8, 8)).expect("a blank crop encodes");
    let requests = ["ask-one", "ask-two", "ask-three"].map(|prompt| {
        Ok(VlmRequest::region(
            png.clone(),
            (0, 0),
            RegionKind::Figure,
            Some(prompt.to_string()),
        ))
    });

    let llm = table_region_llm_config(server.uri());

    let answers: Vec<Option<String>> = ask_vlm_many(VlmBatchKind::Region, requests.into_iter(), &llm, 3)
        .await
        .into_iter()
        .map(|(answer, _usage, _ms)| answer.ok())
        .collect();

    assert_eq!(answers, [Some("one".to_string()), None, Some("three".to_string())]);
}

/// Requests in flight now and the most seen in flight at once, with a wake for each change.
type InFlight = std::sync::Arc<(std::sync::Mutex<(usize, usize)>, std::sync::Condvar)>;

/// A chat endpoint that holds each request until `until` have been in flight at once (or `hold` passes).
fn in_flight_probe(answer: &'static str, hold: std::time::Duration, until: usize) -> (String, InFlight) {
    use std::io::{BufRead, BufReader, Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("the probe binds");
    let url = format!("http://{}", listener.local_addr().expect("the probe has an address"));
    let state: InFlight = std::sync::Arc::new(Default::default());
    let shared = std::sync::Arc::clone(&state);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let state = std::sync::Arc::clone(&shared);
            std::thread::spawn(move || {
                let mut reader = BufReader::new(&stream);
                let mut length = 0usize;
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    line.clear();
                }
                let _ = reader.read_exact(&mut vec![0; length]);
                let (lock, wake) = &*state;
                let mut seen = lock.lock().expect("probe state");
                seen.0 += 1;
                seen.1 = seen.1.max(seen.0);
                wake.notify_all();
                let (mut seen, _) = wake
                    .wait_timeout_while(seen, hold, |seen| seen.1 < until)
                    .expect("probe state");
                seen.0 -= 1;
                drop(seen);
                let reply = chat_answer(answer).to_string();
                let _ = write!(
                    &stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            });
        }
    });
    (url, state)
}

/// A document's regions go as one batch of `max_concurrency` in flight, one when it is unset, so
/// regions on different pages are in flight together.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regions_on_different_pages_are_asked_together_up_to_max_concurrency() {
    let detection = DetectionResult::new(
        1_275,
        1_650,
        vec![LayoutDetection::new(
            LayoutClass::Table,
            0.9,
            BBox::new(100.0, 400.0, 1_100.0, 1_000.0),
        )],
    );
    let regions = VlmRegionConfig::default();
    for (max_concurrency, hold, in_flight) in [(Some(2), 5_000, 2), (None, 200, 1)] {
        let (url, state) = in_flight_probe("<fcel>a<fcel>b<nl>", std::time::Duration::from_millis(hold), 2);
        let llm = LlmConfig {
            max_concurrency,
            ..table_region_llm_config(url)
        };
        let reads = extract_vlm_regions(
            &[
                std::sync::Arc::new(image::RgbImage::new(1_275, 1_650)),
                std::sync::Arc::new(image::RgbImage::new(1_275, 1_650)),
            ],
            &[
                vec![make_hint(LayoutHintClass::Table, 0.9)],
                vec![make_hint(LayoutHintClass::Table, 0.9)],
            ],
            &[detection.clone(), detection.clone()],
            &RegionPlan {
                llm: &llm,
                regions: Some(&regions),
                budget: None,
            },
        )
        .await;

        assert_eq!(reads.results.len(), 2);
        assert_eq!(state.0.lock().expect("probe state").1, in_flight, "{max_concurrency:?}");
    }
}

/// Task prompts go at temperature 0 on the request alone, so they share the endpoint's one
/// client and its `max_concurrency` cap with the requests at the configured temperature.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_at_both_temperatures_share_one_max_concurrency_cap() {
    let (url, state) = in_flight_probe("answer", std::time::Duration::from_millis(500), 3);
    let llm = LlmConfig {
        temperature: Some(0.7),
        max_concurrency: Some(2),
        ..table_region_llm_config(url)
    };
    let png = encode_region_png(0, &image::RgbImage::new(8, 8)).expect("a blank crop encodes");
    let requests = [
        (RegionKind::DenseTable, Some(DEFAULT_TABLE_PROMPT)),
        (RegionKind::Figure, None),
        (RegionKind::DenseTable, Some(DEFAULT_TABLE_PROMPT)),
        (RegionKind::Figure, None),
    ]
    .map(|(kind, prompt)| {
        Ok(VlmRequest::region(
            png.clone(),
            (0, 0),
            kind,
            prompt.map(str::to_string),
        ))
    });

    let answers = ask_vlm_many(VlmBatchKind::Region, requests.into_iter(), &llm, 4).await;

    assert!(answers.iter().all(|(answer, _usage, _ms)| answer.is_ok()));
    assert_eq!(state.0.lock().expect("probe state").1, 2);
}

/// The batch line's message, target and fields, as the CLI's log format writes them.
#[tokio::test]
async fn a_batch_logs_its_kind_and_request_count() {
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(chat_answer("answer")))
        .mount(&server)
        .await;
    let png = encode_region_png(0, &image::RgbImage::new(8, 8)).expect("a blank crop encodes");
    let requests = (0..3).map(|_| Ok(VlmRequest::region(png.clone(), (0, 0), RegionKind::Figure, None)));
    // Without a global default, a callsite another thread reached first stays cached as never.
    let _ = tracing::subscriber::set_global_default(tracing_subscriber::registry());
    let log = tempfile::NamedTempFile::new().expect("a log file");
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter("warn,xberg::region_vlm=info")
        .with_writer(log.reopen().expect("the log reopens"))
        .with_ansi(false)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    ask_vlm_many(
        VlmBatchKind::Region,
        requests,
        &table_region_llm_config(server.uri()),
        2,
    )
    .await;
    drop(guard);

    let log = std::fs::read_to_string(log.path()).expect("the log reads");
    assert!(
        log.lines()
            .any(|line| line.contains(" INFO xberg::region_vlm: VLM batch kind=\"region\" requests=3 concurrency=2 ")),
        "{log}"
    );
}

#[test]
fn test_min_pixel_area_constant() {
    const { assert!(MIN_REGION_PIXEL_AREA > 0) };
}

fn element_with_bbox(page: u32, top: f64) -> crate::types::internal::InternalElement {
    use crate::types::BoundingBox;
    use crate::types::internal::{ElementKind, InternalElement};

    let mut element = InternalElement::text(ElementKind::Paragraph, "existing", 0);
    element.page = Some(page);
    element.bbox = Some(BoundingBox {
        x0: 0.0,
        y0: top - 10.0,
        x1: 100.0,
        y1: top,
    });
    element
}

fn hint_with_top(top: f32) -> LayoutHint {
    LayoutHint {
        class_name: LayoutHintClass::Table,
        confidence: 0.9,
        left: 50.0,
        bottom: top - 100.0,
        right: 400.0,
        top,
    }
}

#[test]
fn should_splice_vlm_result_at_its_bbox_anchor_not_at_document_end() {
    use crate::types::internal::InternalDocument;

    let mut document = InternalDocument::default();
    // Page 1: a paragraph above the region (top=750) and one below it (top=400).
    document.elements.push(element_with_bbox(1, 750.0));
    document.elements.push(element_with_bbox(1, 400.0));
    // Page 2: an unrelated paragraph, which must stay after the injected result.
    document.elements.push(element_with_bbox(2, 700.0));

    let results = vec![RegionVlmResult {
        page_index: 0,
        markdown: "VLM TABLE".to_string(),
        hint: hint_with_top(600.0),
    }];

    inject_region_results(&mut document, results, None);

    assert_eq!(document.elements.len(), 4);
    assert_eq!(document.elements[0].text, "existing");
    assert_eq!(document.elements[0].page, Some(1));
    assert_eq!(document.elements[1].text, "VLM TABLE");
    assert_eq!(document.elements[1].page, Some(1));
    assert_eq!(document.elements[2].text, "existing");
    assert_eq!(document.elements[2].page, Some(1));
    assert_eq!(document.elements[3].page, Some(2));
}

#[test]
fn should_append_vlm_result_after_page_when_no_element_bbox_is_below_it() {
    use crate::types::internal::InternalDocument;

    let mut document = InternalDocument::default();
    document.elements.push(element_with_bbox(1, 750.0));
    document.elements.push(element_with_bbox(1, 700.0));

    let results = vec![RegionVlmResult {
        page_index: 0,
        markdown: "VLM CAPTION".to_string(),
        hint: hint_with_top(600.0),
    }];

    inject_region_results(&mut document, results, None);

    assert_eq!(document.elements.len(), 3);
    assert_eq!(document.elements[2].text, "VLM CAPTION");
}

pub(super) fn page_break() -> crate::types::internal::InternalElement {
    use crate::types::internal::{ElementKind, InternalElement};

    InternalElement::text(ElementKind::PageBreak, "", 0)
}

fn page_shape(document: &crate::types::internal::InternalDocument) -> Vec<(Option<u32>, bool)> {
    use crate::types::internal::ElementKind;

    document
        .elements
        .iter()
        .map(|element| (element.page, matches!(element.kind, ElementKind::PageBreak)))
        .collect()
}

#[test]
fn should_break_before_vlm_result_on_trailing_page_with_no_elements() {
    use crate::types::internal::InternalDocument;

    let mut document = InternalDocument::default();
    document.elements.push(element_with_bbox(1, 700.0));

    let results = vec![RegionVlmResult {
        page_index: 1,
        markdown: "VLM TABLE".to_string(),
        hint: hint_with_top(600.0),
    }];

    inject_region_results(&mut document, results, None);

    assert_eq!(
        page_shape(&document),
        vec![(Some(1), false), (None, true), (Some(2), false)]
    );
    assert_eq!(document.elements[2].text, "VLM TABLE");
}

#[test]
fn should_give_vlm_result_on_page_with_no_elements_breaks_on_both_sides() {
    use crate::types::internal::{InternalDocument, Relationship, RelationshipKind, RelationshipTarget};

    let mut document = InternalDocument::default();
    document.elements.push(element_with_bbox(1, 700.0));
    document.elements.push(page_break());
    document.elements.push(element_with_bbox(3, 700.0));
    document.relationships.push(Relationship {
        source: 0,
        target: RelationshipTarget::Index(2),
        kind: RelationshipKind::InternalLink,
    });

    let results = vec![
        RegionVlmResult {
            page_index: 1,
            markdown: "VLM FIGURE".to_string(),
            hint: hint_with_top(600.0),
        },
        RegionVlmResult {
            page_index: 1,
            markdown: "VLM TABLE".to_string(),
            hint: hint_with_top(300.0),
        },
    ];

    inject_region_results(&mut document, results, None);

    assert_eq!(
        page_shape(&document),
        vec![
            (Some(1), false),
            (None, true),
            (Some(2), false),
            (Some(2), false),
            (None, true),
            (Some(3), false)
        ]
    );
    assert_eq!(document.elements[2].text, "VLM FIGURE");
    assert_eq!(document.elements[3].text, "VLM TABLE");
    assert_eq!(
        document.relationships[0].target,
        RelationshipTarget::Index(5),
        "the page-3 target must follow both results and the added break"
    );
}

fn list_marker(kind: crate::types::internal::ElementKind) -> crate::types::internal::InternalElement {
    crate::types::internal::InternalElement::text(kind, "", 0)
}

fn list_item(page: u32) -> crate::types::internal::InternalElement {
    use crate::types::internal::{ElementKind, InternalElement};

    InternalElement::text(ElementKind::ListItem { ordered: false }, "item", 0).with_page(page)
}

#[test]
fn should_place_vlm_result_on_leading_empty_page_before_next_page_list() {
    use crate::types::internal::{ElementKind, InternalDocument, Relationship, RelationshipKind, RelationshipTarget};

    let mut document = InternalDocument::default();
    document
        .elements
        .push(list_marker(ElementKind::ListStart { ordered: false }));
    document.elements.push(list_item(2));
    document.elements.push(list_marker(ElementKind::ListEnd));
    document.relationships.push(Relationship {
        source: 1,
        target: RelationshipTarget::Index(1),
        kind: RelationshipKind::InternalLink,
    });

    let results = vec![RegionVlmResult {
        page_index: 0,
        markdown: "VLM TABLE".to_string(),
        hint: hint_with_top(600.0),
    }];

    inject_region_results(&mut document, results, None);

    assert_eq!(
        page_shape(&document),
        vec![
            (Some(1), false),
            (None, true),
            (None, false),
            (Some(2), false),
            (None, false)
        ]
    );
    assert_eq!(document.elements[0].text, "VLM TABLE");
    assert!(matches!(document.elements[2].kind, ElementKind::ListStart { .. }));
    assert_eq!(document.relationships[0].source, 3);
    assert_eq!(document.relationships[0].target, RelationshipTarget::Index(3));
}

#[test]
fn should_place_vlm_result_on_empty_page_before_next_page_list() {
    use crate::types::internal::{ElementKind, InternalDocument};

    let mut document = InternalDocument::default();
    document.elements.push(element_with_bbox(1, 700.0));
    document.elements.push(page_break());
    document
        .elements
        .push(list_marker(ElementKind::ListStart { ordered: false }));
    document.elements.push(list_item(3));

    let results = vec![RegionVlmResult {
        page_index: 1,
        markdown: "VLM TABLE".to_string(),
        hint: hint_with_top(600.0),
    }];

    inject_region_results(&mut document, results, None);

    assert_eq!(
        page_shape(&document),
        vec![
            (Some(1), false),
            (None, true),
            (Some(2), false),
            (None, true),
            (None, false),
            (Some(3), false)
        ]
    );
    assert_eq!(document.elements[2].text, "VLM TABLE");
    assert!(matches!(document.elements[4].kind, ElementKind::ListStart { .. }));
}

#[test]
fn should_break_before_vlm_result_after_last_page_closing_list() {
    use crate::types::internal::{ElementKind, InternalDocument};

    let mut document = InternalDocument::default();
    document
        .elements
        .push(list_marker(ElementKind::ListStart { ordered: false }));
    document.elements.push(list_item(1));
    document.elements.push(list_marker(ElementKind::ListEnd));

    let results = vec![RegionVlmResult {
        page_index: 1,
        markdown: "VLM TABLE".to_string(),
        hint: hint_with_top(600.0),
    }];

    inject_region_results(&mut document, results, None);

    assert_eq!(
        page_shape(&document),
        vec![
            (None, false),
            (Some(1), false),
            (None, false),
            (None, true),
            (Some(2), false)
        ]
    );
    assert_eq!(document.elements[4].text, "VLM TABLE");
}

#[test]
fn should_shift_relationship_indices_when_splicing_before_referenced_elements() {
    use crate::types::internal::{InternalDocument, Relationship, RelationshipKind, RelationshipTarget};

    let mut document = InternalDocument::default();
    // index 0: paragraph above the region (stays before the splice point)
    document.elements.push(element_with_bbox(1, 750.0));
    // index 1: paragraph below the region (splice must land before this one)
    document.elements.push(element_with_bbox(1, 400.0));
    // index 2: unrelated element on page 2
    document.elements.push(element_with_bbox(2, 700.0));

    // A caption relationship recorded before splicing, pointing at raw indices.
    document.relationships.push(Relationship {
        source: 1,
        target: RelationshipTarget::Index(2),
        kind: RelationshipKind::Caption,
    });
    // A relationship entirely before the splice point must be left untouched.
    document.relationships.push(Relationship {
        source: 0,
        target: RelationshipTarget::Key("unresolved".to_string()),
        kind: RelationshipKind::InternalLink,
    });

    let results = vec![RegionVlmResult {
        page_index: 0,
        markdown: "VLM TABLE".to_string(),
        hint: hint_with_top(600.0),
    }];

    inject_region_results(&mut document, results, None);

    // The new element was inserted at index 1, so indices >= 1 shift by one.
    assert_eq!(document.elements[1].text, "VLM TABLE");
    assert_eq!(document.elements[2].text, "existing");
    assert_eq!(document.relationships[0].source, 2, "source index 1 must shift to 2");
    assert_eq!(
        document.relationships[0].target,
        RelationshipTarget::Index(3),
        "target index 2 must shift to 3"
    );
    assert_eq!(
        document.relationships[1].source, 0,
        "relationship before the splice point must not shift"
    );
    assert_eq!(
        document.relationships[1].target,
        RelationshipTarget::Key("unresolved".to_string()),
        "unresolved key targets are untouched"
    );
}

/// Letters and digits count in any script, LaTeX command names and environment specs do not, and
/// a math italic letter in the text layer reads as its ASCII letter.
#[cfg(feature = "formula-recognition")]
#[test]
fn text_layer_share_compares_letters_and_digits_not_latex_markup() {
    assert_eq!(text_layer_share(r"\frac{a}{b} + \alpha", "a b \u{3b1}"), Some(1.0));
    assert_eq!(text_layer_share(r"\frac{a}{b} + \alpha", "a b"), Some(2.0 / 3.0));
    assert_eq!(text_layer_share(r"\begin{array}{cc} x \end{array}", "x"), Some(1.0));
    assert_eq!(
        text_layer_share(r"\begin{array}{@{}c@{}} x \end{array}", "x"),
        Some(1.0)
    );
    assert_eq!(
        text_layer_share(r"\begin{array}{@{\{}c} xyz\end{array}", "xyz"),
        Some(1.0),
        "an escaped brace in a column spec is not a group"
    );
    assert_eq!(text_layer_share(r"\begin{matrix}{x}\end{matrix}", "x"), Some(1.0));
    assert_eq!(text_layer_share("x = 2", "\u{1d465} 2"), Some(1.0));
    assert_eq!(text_layer_share("\u{3b1}\u{3b2}", "a b"), Some(0.0));
    assert_eq!(text_layer_share("a b c d", "a b c"), Some(0.75));
    assert_eq!(text_layer_share("x", "= + -"), None);
}

/// A Greek letter written as its command counts as the letter, a variant form as its plain one;
/// an answer of symbol commands alone still carries nothing.
#[cfg(feature = "formula-recognition")]
#[test]
fn text_layer_share_reads_a_greek_command_as_its_letter() {
    assert_eq!(text_layer_share(r"\alpha+\beta", "\u{3b1} + \u{3b2}"), Some(1.0));
    assert_eq!(text_layer_share(r"\Gamma(\epsilon)", "\u{393}(\u{3b5})"), Some(1.0));
    assert_eq!(text_layer_share(r"\varphi", "\u{3d5}"), Some(1.0));
    assert_eq!(text_layer_share(r"\kappa", "\u{3f0}"), Some(1.0));
    assert_eq!(text_layer_share("\u{3ba}", "\u{3f0}"), Some(1.0));
    assert_eq!(text_layer_share(r"\Phi", r"\phi"), Some(1.0));
    assert_eq!(text_layer_share("\u{3a6}", "\u{3d5}"), Some(1.0));
    assert_eq!(text_layer_share(r"\to \cdot", "a b"), Some(0.0));
}

/// A bold or italic Greek letter in the text layer reads as its plain letter, a symbol form as its
/// plain one, and a dotless i as `i`.
#[cfg(feature = "formula-recognition")]
#[test]
fn text_layer_share_reads_a_math_greek_letter_as_its_letter() {
    assert_eq!(text_layer_share(r"\alpha", "\u{1d6fc}"), Some(1.0));
    assert_eq!(text_layer_share(r"\Omega + \beta", "\u{1d6c0} + \u{1d6c3}"), Some(1.0));
    assert_eq!(
        text_layer_share(r"\epsilon \phi \phi", "\u{1d716} \u{1d719} \u{1d711}"),
        Some(1.0)
    );
    assert_eq!(text_layer_share(r"\kappa", "\u{1d718}"), Some(1.0));
    assert_eq!(text_layer_share("i", "\u{1d6a4}"), Some(1.0));
}

/// A formula request is capped at the formula token limit, or the configured one when lower.
#[cfg(feature = "formula-recognition")]
#[test]
fn a_formula_request_is_capped_at_the_formula_token_limit() {
    let cap = |max_tokens| {
        let llm = LlmConfig {
            max_tokens,
            ..LlmConfig::default()
        };
        VlmRequest::formula(Vec::new(), (0, 0), DEFAULT_FORMULA_PROMPT.to_string(), &llm).max_tokens
    };
    assert_eq!(
        [cap(None), cap(Some(4_096)), cap(Some(300))],
        [Some(1_024), Some(1_024), Some(300)]
    );
}
