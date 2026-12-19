#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

use xberg::{ExtractInput, ExtractInputWithOptions, ExtractedDocument, ExtractionConfig, FormatMetadata};

fn input(limit: Option<i64>) -> ExtractInputWithOptions {
    let mut input = ExtractInputWithOptions::new(ExtractInput::from_bytes(PDF.to_vec(), "application/pdf", None));
    input.pdf_page_limit = limit;
    input
}

fn run(input: ExtractInputWithOptions, config: &ExtractionConfig) -> xberg::Result<ExtractedDocument> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut output = runtime.block_on(xberg::extract_batch_with_input_options(vec![input], config))?;
    if let Some(error) = output.errors.pop() {
        return Err(xberg::XbergError::Other(error.message));
    }
    Ok(output.results.remove(0))
}

const PDF: &[u8] = include_bytes!("../../../fixtures/repros/blank-page-coverage/empty-middle.pdf");

fn config(backend: &str) -> ExtractionConfig {
    let options = serde_json::json!({"backend": backend});
    serde_json::from_value(serde_json::json!({
        "pdf_options": options,
        "pages": {"extract_pages": true},
        "disable_ocr": true,
        "use_cache": false
    }))
    .unwrap()
}

fn check_prefix(backend: &str) {
    let full = run(input(None), &config(backend)).unwrap();
    let all_boundaries = full.metadata.pages.unwrap().boundaries.unwrap();
    assert_eq!(all_boundaries.last().unwrap().page_number, 3);
    for (limit, visible) in [(Some(1), 1), (Some(2), 2), (Some(3), 3), (Some(8), 3), (None, 3)] {
        let doc = run(input(limit), &config(backend)).unwrap();
        assert_eq!(doc.counts.pages, 3);
        assert!(
            !doc.metadata
                .additional
                .contains_key("xberg:internal:pdf-source-page-count")
        );
        let warnings: Vec<_> = doc
            .processing_warnings
            .iter()
            .filter(|w| w.source == "pdf_page_limit")
            .collect();
        assert_eq!(warnings.len(), usize::from(visible < 3));
        if let Some(warning) = warnings.first() {
            assert!(warning.message.contains(&format!("1 through {visible} of 3")));
            let skipped = if visible == 1 {
                "skipped pages 2 through 3"
            } else {
                "skipped page 3"
            };
            assert!(warning.message.contains(skipped), "{}", warning.message);
        }
        let mut no_metadata = config(backend);
        no_metadata.pdf_options.as_mut().unwrap().extract_metadata = false;
        // Without metadata, the unlimited PDFium path counts the two pages with text.
        // Only actual truncation overrides that historic count with the physical total.
        let expected_count = if backend == "pdfium" && visible == 3 { 2 } else { 3 };
        assert_eq!(run(input(limit), &no_metadata).unwrap().counts.pages, expected_count);
        assert!(doc.content.contains("First page body"));
        assert_eq!(doc.content.contains("Last page body"), visible == 3);
        assert!(doc.pages.iter().flatten().all(|p| p.page_number as usize <= visible));
        let pages = doc.metadata.pages.unwrap();
        assert_eq!(pages.total_count, 3);
        let expected = all_boundaries
            .iter()
            .map(|p| p.page_number)
            .take_while(|&p| p as usize <= visible);
        assert!(pages.boundaries.unwrap().iter().map(|p| p.page_number).eq(expected));
        assert!(matches!(doc.metadata.format, Some(FormatMetadata::Pdf(pdf)) if pdf.page_count == Some(3)));
        if backend == "native" {
            let returned = doc.pages.unwrap();
            assert_eq!(returned.len(), visible);
            if visible >= 2 {
                assert!(returned[1].content.trim().is_empty());
            }
        }
    }
}

#[test]
fn native_page_limit_counts_blank_pages() {
    check_prefix("native");
}

#[test]
fn page_limit_applies_when_extract_pages_is_disabled() {
    let mut cfg = config("native");
    cfg.pages.as_mut().unwrap().extract_pages = false;
    let doc = run(input(Some(2)), &cfg).unwrap();
    assert_eq!(doc.counts.pages, 3);
    assert!(doc.content.contains("First page body"));
    assert!(!doc.content.contains("Last page body"));
    assert!(
        doc.processing_warnings
            .iter()
            .any(|warning| warning.source == "pdf_page_limit")
    );
}

#[allow(deprecated)] // sets the token through the config field, as 1.x callers do
#[tokio::test]
async fn timed_inputs_preserve_caller_cancellation_and_isolate_page_limits() {
    use xberg::cancellation::CancellationToken;
    use xberg::core::extract::extract_with_input_options;

    let token = CancellationToken::new();
    let mut cfg = config("native");
    cfg.cancel_token = Some(token.clone());
    cfg.extraction_timeout_secs = Some(30);

    let limited = extract_with_input_options(input(Some(1)), &cfg).await.unwrap();
    assert!(limited.results[0].content.contains("First page body"));
    assert!(!limited.results[0].content.contains("Last page body"));
    let full = extract_with_input_options(input(None), &cfg).await.unwrap();
    assert!(full.results[0].content.contains("Last page body"));

    let batch = xberg::extract_batch_with_input_options(vec![input(Some(1)), input(None)], &cfg)
        .await
        .unwrap();
    assert!(batch.errors.is_empty());
    assert!(batch.results[0].content.contains("First page body"));
    assert!(!batch.results[0].content.contains("Last page body"));
    assert!(batch.results[1].content.contains("Last page body"));

    token.cancel();
    assert!(matches!(
        extract_with_input_options(input(Some(1)), &cfg).await,
        Err(xberg::XbergError::Cancelled)
    ));
}

#[test]
fn parent_limit_does_not_truncate_an_attached_pdf() {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut parent = Document::load_mem(PDF).unwrap();
    let stream = parent.add_object(Stream::new(dictionary! { "Type" => "EmbeddedFile" }, PDF.to_vec()));
    let filespec = parent.add_object(dictionary! { "EF" => dictionary! { "F" => stream } });
    parent.catalog_mut().unwrap().set(
        "Names",
        dictionary! {
            "EmbeddedFiles" => dictionary! {
                "Names" => vec![Object::string_literal("child.pdf"), filespec.into()],
            },
        },
    );
    let mut bytes = Vec::new();
    parent.save_to(&mut bytes).unwrap();
    let mut request = ExtractInputWithOptions::new(ExtractInput::from_bytes(bytes, "application/pdf", None));
    request.pdf_page_limit = Some(1);
    let parent = run(request, &config("native")).unwrap();
    assert!(!parent.content.contains("Last page body"));
    let children = parent.children.unwrap();
    assert_eq!(children.len(), 1);
    let child = &children[0].result;
    assert!(child.content.contains("Last page body"));
    assert!(!child.processing_warnings.iter().any(|w| w.source == "pdf_page_limit"));
}

#[test]
fn bookmark_to_a_missing_page_dictionary_respects_its_position_in_kids() {
    use lopdf::{Document, Object, dictionary};

    let mut pdf = Document::load_mem(PDF).unwrap();
    let second = pdf.get_pages()[&2];
    pdf.objects.remove(&second).unwrap(); // Keep the page slot in /Kids.
    let bookmark = pdf.add_object(dictionary! {
        "Title" => Object::string_literal("Second page"),
        "Dest" => vec![Object::Reference(second), Object::Name(b"Fit".to_vec())],
    });
    let outlines = pdf.add_object(dictionary! { "Type" => "Outlines", "First" => bookmark, "Last" => bookmark });
    pdf.catalog_mut().unwrap().set("Outlines", outlines);

    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    for limit in [2, 1] {
        let mut request =
            ExtractInputWithOptions::new(ExtractInput::from_bytes(bytes.clone(), "application/pdf", None));
        request.pdf_page_limit = Some(limit);
        let result = run(request, &config("native")).unwrap();
        let uris = result.uris.unwrap_or_default();
        let links: Vec<_> = uris
            .iter()
            .filter(|uri| uri.label.as_deref() == Some("Second page"))
            .collect();
        if limit == 2 {
            assert_eq!(links.len(), 1);
            assert_eq!(links[0].url, "#page=2");
            assert_eq!(links[0].page, Some(2));
        } else {
            assert!(links.is_empty());
        }
    }
}

#[test]
fn truncated_pdf_does_not_inherit_a_visible_page_for_an_out_of_range_figure() {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut pdf = Document::load_mem(PDF).unwrap();
    let pages = pdf.get_pages();
    let first = pages[&1];
    let last = pages[&3];
    // The page remains in /Kids but cannot be located by following /Parent.
    pdf.get_object_mut(last)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .remove(b"Parent");
    let image = pdf.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => 1, "Height" => 1,
            "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
        },
        vec![255, 0, 0],
    ));
    let paint = pdf.add_object(Stream::new(dictionary! {}, b"q 32 0 0 32 0 0 cm /Im Do Q".to_vec()));
    for page in [first, last] {
        let dict = pdf.get_object_mut(page).unwrap().as_dict_mut().unwrap();
        dict.set("Resources", dictionary! { "XObject" => dictionary! { "Im" => image } });
        dict.set("Contents", paint);
    }

    let root = pdf.new_object_id();
    let section = pdf.new_object_id();
    let hidden = pdf.add_object(dictionary! {
        "Type" => "StructElem", "S" => "Figure", "P" => section, "Pg" => last,
        "Alt" => Object::string_literal("last page figure"),
    });
    let visible = pdf.add_object(dictionary! {
        "Type" => "StructElem", "S" => "Figure", "P" => section,
        "Alt" => Object::string_literal("first page figure"),
    });
    pdf.set_object(
        section,
        dictionary! {
            "Type" => "StructElem", "S" => "Sect", "P" => root, "Pg" => first,
            "K" => vec![Object::Reference(hidden), Object::Reference(visible)],
        },
    );
    pdf.set_object(root, dictionary! { "Type" => "StructTreeRoot", "K" => section });
    pdf.catalog_mut().unwrap().set("StructTreeRoot", root);
    for page_entry in [None, Some(Object::Null), Some(Object::Reference(pdf.new_object_id()))] {
        let has_explicit_page = page_entry.is_some();
        if let Some(entry) = page_entry {
            pdf.get_object_mut(visible)
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .set("Pg", entry);
        }
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();

        let mut config = config("native");
        config.images = Some(serde_json::from_value(serde_json::json!({"extract_images": true})).unwrap());
        for limit in [None, Some(1), Some(3), Some(4)] {
            let truncated = limit == Some(1);
            let mut request =
                ExtractInputWithOptions::new(ExtractInput::from_bytes(bytes.clone(), "application/pdf", None));
            request.pdf_page_limit = limit;
            let images = run(request, &config).unwrap().images.unwrap();
            let expected = if has_explicit_page && truncated {
                None
            } else {
                Some("first page figure")
            };
            assert_eq!(images[0].description.as_deref(), expected);
            if !truncated {
                assert_eq!(images[1].description.as_deref(), Some("last page figure"));
            } else {
                assert_eq!(images.len(), 1);
            }
        }
    }
}

fn shared_button_pdf() -> (lopdf::Document, lopdf::ObjectId, lopdf::ObjectId, lopdf::ObjectId) {
    use lopdf::{Document, Object, dictionary};

    let mut pdf = Document::load_mem(PDF).unwrap();
    let pages = pdf.get_pages();
    let parent = pdf.new_object_id();
    let first_widget = pdf.add_object(dictionary! {
        "Subtype" => "Widget", "P" => pages[&1], "Parent" => parent,
        "Rect" => vec![10.into(), 10.into(), 20.into(), 20.into()],
    });
    let last_widget = pdf.add_object(dictionary! {
        "Subtype" => "Widget", "P" => pages[&3], "Parent" => parent,
        "Rect" => vec![10.into(), 10.into(), 20.into(), 20.into()],
    });
    for (page, widget) in [(pages[&1], first_widget), (pages[&3], last_widget)] {
        pdf.get_object_mut(page)
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("Annots", vec![Object::Reference(widget)]);
    }
    pdf.set_object(
        parent,
        dictionary! {
            "FT" => "Btn", "T" => Object::string_literal("answer"),
            "Kids" => vec![Object::Reference(first_widget), Object::Reference(last_widget)],
        },
    );
    pdf.catalog_mut()
        .unwrap()
        .set("AcroForm", dictionary! { "Fields" => vec![Object::Reference(parent)] });

    (pdf, parent, first_widget, last_widget)
}

#[test]
fn a_retained_child_value_does_not_select_a_different_ancestor_value() {
    use lopdf::{Object, dictionary};

    let (mut pdf, root, first, last) = shared_button_pdf();
    let stream = pdf.add_object(lopdf::Stream::new(
        dictionary! { "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 10.into(), 20.into()] },
        Vec::new(),
    ));
    let mut children = Vec::new();
    for (widget, name, value) in [(first, "first", "Early"), (last, "last", "Late")] {
        let child = pdf.add_object(dictionary! {
            "T" => Object::string_literal(name), "V" => value, "Parent" => root,
            "Kids" => vec![Object::Reference(widget)],
        });
        let widget = pdf.get_dictionary_mut(widget).unwrap();
        widget.set("Parent", child);
        let mut states = dictionary! { "Off" => stream };
        states.set(value, stream);
        widget.set("AP", dictionary! { "N" => states });
        children.push(Object::Reference(child));
    }
    pdf.get_dictionary_mut(last).unwrap().set("AS", "Late");
    let group = pdf.get_dictionary_mut(root).unwrap();
    group.set("V", "Late");
    group.set("Kids", children);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    let mut cfg = config("native");
    cfg.output_format = xberg::core::config::OutputFormat::Markdown;
    for limit in [None, Some(1)] {
        let mut request =
            ExtractInputWithOptions::new(ExtractInput::from_bytes(bytes.clone(), "application/pdf", None));
        request.pdf_page_limit = limit;
        let result = run(request, &cfg).unwrap();
        assert!(
            result
                .form_fields
                .iter()
                .any(|field| field.value.as_deref() == Some("Early"))
        );
        assert_eq!(
            result
                .form_fields
                .iter()
                .any(|field| field.value.as_deref() == Some("Late")),
            limit.is_none()
        );
        assert!(result.content.contains("Early"));
        assert_eq!(result.content.contains("Late"), limit.is_none());
    }
}

fn assert_page_limited_button_unset(mut pdf: lopdf::Document) {
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    let mut request = ExtractInputWithOptions::new(ExtractInput::from_bytes(bytes, "application/pdf", None));
    request.pdf_page_limit = Some(1);
    let result = run(request, &config("native")).unwrap();
    let answer = result.form_fields.iter().find(|field| field.name == "answer").unwrap();
    assert_eq!(answer.value, None);
}

#[test]
fn invalid_button_option_index_does_not_fall_back_to_a_name() {
    use lopdf::Object;

    for index in ["2", "-1", "9999999999999999999999999999999999999999"] {
        let (mut pdf, group, _, _) = shared_button_pdf();
        let field = pdf.get_dictionary_mut(group).unwrap();
        field.set("Ff", 1 << 15);
        field.set("V", Object::Name(index.as_bytes().to_vec()));
        field.set("Opt", vec![Object::string_literal("A"), Object::string_literal("B")]);
        assert_page_limited_button_unset(pdf);
    }
}

#[test]
fn invalid_sibling_appearance_state_does_not_select_the_retained_checkbox() {
    let (mut pdf, group, _, skipped) = shared_button_pdf();
    pdf.get_dictionary_mut(group).unwrap().set("V", "Yes");
    pdf.get_dictionary_mut(skipped).unwrap().set("AS", 17);
    assert_page_limited_button_unset(pdf);
}

#[test]
fn null_widget_appearance_inherits_like_an_omitted_state() {
    use lopdf::Object;

    let (mut pdf, group, retained, skipped) = shared_button_pdf();
    pdf.get_dictionary_mut(group).unwrap().set("V", "Yes");
    pdf.get_dictionary_mut(skipped).unwrap().set("AS", "Off");
    let null = pdf.add_object(Object::Null);
    for state in [None, Some(Object::Null), Some(Object::Reference(null))] {
        if let Some(state) = state {
            pdf.get_dictionary_mut(retained).unwrap().set("AS", state);
        }
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        let mut request = ExtractInputWithOptions::new(ExtractInput::from_bytes(bytes, "application/pdf", None));
        request.pdf_page_limit = Some(1);
        let result = run(request, &config("native")).unwrap();
        let answer = result.form_fields.iter().find(|field| field.name == "answer").unwrap();
        assert_eq!(answer.value.as_deref(), Some("true"));
    }
}

#[test]
fn button_without_appearance_state_only_inherits_a_supported_value() {
    use lopdf::{Object, Stream, dictionary};

    let (mut pdf, parent, first, last) = shared_button_pdf();
    let normal = pdf.add_object(Stream::new(
        dictionary! { "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 10.into(), 20.into()] },
        Vec::new(),
    ));
    let mut cfg = config("native");
    cfg.output_format = xberg::core::config::OutputFormat::Markdown;
    const RADIO: i64 = 1 << 15;
    const CHECKBOX: i64 = 0;
    const IN_UNISON: i64 = 1 << 25;
    for ([first_on, last_on], selected, flags, last_state, visible) in [
        (["Yes", "Yes"], "Yes", CHECKBOX, Some("Yes"), true),
        (["Early", "Yes"], "Yes", CHECKBOX, Some("Yes"), false),
        (["Early", "Late"], "Late", RADIO, None, false),
        (["Early", "Late"], "Early", RADIO, None, true),
        (["Shared", "Shared"], "Shared", RADIO, None, false),
        (["Shared", "Shared"], "Shared", RADIO | IN_UNISON, None, true),
        (["Shared", "Shared"], "Shared", RADIO, Some("Shared"), false),
        (["Shared", "Shared"], "Shared", RADIO | IN_UNISON, Some("Shared"), true),
        (["Early", "Late"], "Late", RADIO | IN_UNISON, Some("Late"), false),
    ] {
        for (widget, on_state) in [(first, first_on), (last, last_on)] {
            let mut states = dictionary! { "Off" => normal };
            states.set(on_state, normal);
            let states = pdf.add_object(states);
            let appearance = pdf.add_object(dictionary! { "N" => states });
            pdf.get_dictionary_mut(widget).unwrap().set("AP", appearance);
        }
        if let Some(state) = last_state {
            pdf.get_dictionary_mut(last).unwrap().set("AS", state);
        } else {
            pdf.get_dictionary_mut(last).unwrap().remove(b"AS");
        }
        let group = pdf.get_dictionary_mut(parent).unwrap();
        group.set("Ff", flags);
        group.set("V", Object::Name(selected.as_bytes().to_vec()));
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        for limit in [None, Some(1)] {
            let mut request =
                ExtractInputWithOptions::new(ExtractInput::from_bytes(bytes.clone(), "application/pdf", None));
            request.pdf_page_limit = limit;
            let result = run(request, &cfg).unwrap();
            let output_value = if selected == "Yes" { "true" } else { selected };
            let expected = (limit.is_none() || visible).then_some(output_value);
            let answer = result.form_fields.iter().find(|f| f.name == "answer").unwrap();
            assert_eq!(
                answer.value.as_deref(),
                expected,
                "limit={limit:?}, selected={selected}, flags={flags}"
            );
            assert_eq!(
                result.content.contains(&format!("answer: {output_value}")),
                expected.is_some()
            );
            if expected.is_none() {
                assert!(result.form_fields.iter().all(|f| f.value.is_none()));
            }
        }
    }
}

#[test]
fn shared_button_value_respects_retained_widget_appearance_states() {
    use lopdf::{Object, Stream, dictionary};

    let (mut pdf, parent, first_widget, last_widget) = shared_button_pdf();
    let mut cfg = config("native");
    cfg.output_format = xberg::core::config::OutputFormat::Markdown;
    let normal = pdf.add_object(Stream::new(
        dictionary! { "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 10.into(), 20.into()] },
        Vec::new(),
    ));
    const RADIO: i64 = 1 << 15;
    const CHECKBOX: i64 = 0;
    for (flags, first_state, stream_appearance, last_state, selected, expected) in [
        (RADIO, Some("Off"), false, "LateSelection", "LateSelection", None),
        (
            RADIO,
            Some("EarlySelection"),
            false,
            "Off",
            "EarlySelection",
            Some("EarlySelection"),
        ),
        (RADIO, None, false, "Off", "EarlySelection", Some("EarlySelection")),
        // A normal appearance stream cannot identify a named selection.
        (RADIO, None, true, "Off", "EarlySelection", None),
        (RADIO, None, false, "LateSelection", "LateSelection", None),
        (RADIO | (1 << 25), None, true, "LateSelection", "LateSelection", None),
        (RADIO, None, false, "Off", "Off", Some("false")),
        (RADIO, None, false, "Off", "0", Some("0")),
        (RADIO, None, false, "1", "1", None),
        (RADIO, None, true, "Off", "1", None),
        (CHECKBOX, None, false, "Yes", "Yes", None),
        (CHECKBOX, None, true, "Yes", "Yes", None),
        (CHECKBOX, None, false, "Off", "Yes", Some("true")),
        (CHECKBOX, None, true, "Off", "0", Some("0")),
        (CHECKBOX, None, true, "1", "1", None),
    ] {
        let first = pdf.get_dictionary_mut(first_widget).unwrap();
        if let Some(state) = first_state {
            first.set("AS", Object::Name(state.as_bytes().to_vec()));
        } else {
            first.remove(b"AS");
        }
        if stream_appearance {
            first.set("AP", dictionary! { "N" => normal });
        } else {
            first.remove(b"AP");
        }
        let group = pdf.get_dictionary_mut(parent).unwrap();
        group.set("Ff", flags);
        group.set("V", Object::Name(selected.as_bytes().to_vec()));
        if matches!(selected, "0" | "1") {
            group.set(
                "Opt",
                vec![
                    Object::string_literal("EarlySelection"),
                    Object::string_literal("LateSelection"),
                ],
            );
        } else {
            group.remove(b"Opt");
        }
        pdf.get_dictionary_mut(last_widget)
            .unwrap()
            .set("AS", Object::Name(last_state.as_bytes().to_vec()));
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        let request = ExtractInputWithOptions::new(ExtractInput::from_bytes(bytes, "application/pdf", None));
        let full = run(request.clone(), &cfg).unwrap();
        let full_value = match selected {
            "Off" => "false",
            "Yes" => "true",
            other => other,
        };
        assert!(
            full.form_fields
                .iter()
                .any(|field| field.value.as_deref() == Some(full_value))
        );

        let mut limited_request = request;
        limited_request.pdf_page_limit = Some(1);
        let limited = run(limited_request, &cfg).unwrap();
        assert!(limited.form_fields.iter().any(|field| field.name == "answer"));
        assert!(
            limited
                .form_fields
                .iter()
                .all(|field| field.value.as_deref() == expected)
        );
        assert_eq!(
            limited.content.contains(&format!("answer: {full_value}")),
            expected.is_some()
        );
    }
}

#[test]
fn native_page_limit_only_returns_fields_on_visible_pages() {
    use lopdf::{Document, Object, dictionary};

    let mut pdf = Document::with_version("1.4");
    let page_tree = pdf.new_object_id();
    let first_page = pdf.new_object_id();
    let second_page = pdf.new_object_id();
    let widget_subtype = pdf.add_object(Object::Name(b"Widget".to_vec()));
    let first_field = pdf.add_object(dictionary! {
        "Subtype" => widget_subtype, "FT" => "Ch", "P" => first_page,
        "T" => Object::string_literal("visible"), "Ff" => 1 << 21,
        "V" => vec![Object::string_literal("first choice"), Object::string_literal("second choice")],
        "Rect" => vec![10.into(), 10.into(), 150.into(), 30.into()],
    });
    let second_field = pdf.add_object(dictionary! {
        "Subtype" => "Widget", "FT" => "Tx", "P" => second_page,
        "T" => Object::string_literal("hidden"), "V" => Object::string_literal("second page value"),
        "Rect" => vec![10.into(), 10.into(), 150.into(), 30.into()],
    });
    for (page, field) in [(first_page, first_field), (second_page, second_field)] {
        pdf.objects.insert(
            page,
            dictionary! {
                "Type" => "Page", "Parent" => page_tree,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Annots" => vec![Object::Reference(field)],
            }
            .into(),
        );
    }
    pdf.objects.insert(page_tree, dictionary! {
        "Type" => "Pages", "Count" => 2, "Kids" => vec![Object::Reference(first_page), Object::Reference(second_page)],
    }.into());
    let no_widget = pdf.add_object(dictionary! {
        "FT" => "Tx", "T" => Object::string_literal("no widget"), "V" => Object::string_literal("unplaced"),
    });
    let direct = dictionary! {
        "FT" => "Tx", "T" => Object::string_literal("direct field"), "V" => Object::string_literal("direct value"),
    };
    let acroform = pdf.add_object(dictionary! {
        "Fields" => vec![Object::Reference(first_field), Object::Reference(second_field),
                         Object::Reference(no_widget), Object::Dictionary(direct)],
    });
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => page_tree, "AcroForm" => acroform });
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();

    let mut request = ExtractInputWithOptions::new(ExtractInput::from_bytes(bytes, "application/pdf", None));
    let mut cfg = config("native");
    cfg.output_format = xberg::core::config::OutputFormat::Markdown;
    let full = run(request.clone(), &cfg).unwrap();
    assert_eq!(full.form_fields.len(), 4);
    assert!(full.form_fields.iter().any(|f| f.name == "no widget"));
    assert!(full.form_fields.iter().any(|f| f.name == "direct field"));
    assert!(full.content.contains("first choice, second choice"));

    request.pdf_page_limit = Some(1);
    let limited = run(request, &cfg).unwrap();
    assert_eq!(limited.form_fields.len(), 1);
    assert_eq!(limited.form_fields[0].name, "visible");
    assert_eq!(
        limited.form_fields[0].value.as_deref(),
        Some("first choice, second choice")
    );
    assert!(limited.content.contains("first choice, second choice"));
    assert!(!limited.content.contains("second page value"));
    for unplaced in ["unplaced", "direct value"] {
        assert!(
            !limited.content.contains(unplaced),
            "a truncated PDF must not splice fields that have no visible widget: {unplaced}"
        );
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn truncated_pdf_only_sends_the_first_render_to_ocr() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
    use xberg::{ExtractedDocument, OcrConfig, Result};

    struct RecordingBackend(AtomicUsize);
    impl Plugin for RecordingBackend {
        fn name(&self) -> &str {
            "page-limit-test"
        }
    }
    #[async_trait::async_trait]
    impl OcrBackend for RecordingBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        fn capabilities(&self) -> xberg::plugins::OcrCapabilities {
            xberg::plugins::OcrCapabilities {
                document_processing: true,
                ..Default::default()
            }
        }
        async fn process_document(&self, _: &std::path::Path, _: &OcrConfig) -> Result<ExtractedDocument> {
            panic!("a truncated extraction must not send the original document to OCR");
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
            self.0.fetch_add(1, Ordering::Relaxed);
            let mut doc = ExtractedDocument::default();
            doc.content = "The first page contains enough readable words for a successful OCR result.".into();
            Ok(doc)
        }
    }
    let backend = Arc::new(RecordingBackend(AtomicUsize::new(0)));
    register_ocr_backend(backend.clone()).unwrap();
    let mut cfg = config("native");
    cfg.ocr_mode = xberg::OcrMode::Auto;
    cfg.ocr_mode = xberg::OcrMode::Force;
    cfg.ocr = Some(OcrConfig {
        backend: backend.name().into(),
        ..Default::default()
    });
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/repros/blank-page-coverage/empty-middle.pdf");
    let mut request = ExtractInputWithOptions::new(ExtractInput::from_uri(path.to_string_lossy().into_owned()));
    request.pdf_page_limit = Some(1);
    let result = run(request, &cfg);
    unregister_ocr_backend(backend.name()).unwrap();
    assert!(result.unwrap().content.contains("enough readable words"));
    assert_eq!(backend.0.load(Ordering::Relaxed), 1);
}

#[cfg(all(feature = "pdf-pdfium", not(target_arch = "wasm32")))]
#[test]
fn pdfium_page_limit_counts_blank_pages() {
    check_prefix("pdfium");
}

#[test]
fn page_limit_rejects_nonpositive_values_and_preserves_the_security_limit() {
    let extract = |limit, config| run(input(limit), &config);
    for invalid in [0, -1, i64::MIN] {
        assert!(
            extract(Some(invalid), config("native"))
                .unwrap_err()
                .to_string()
                .contains("pdf_page_limit")
        );
    }
    #[allow(unused_mut, reason = "pdfium is added only when that backend is compiled in")]
    let mut backends = vec!["native"];
    #[cfg(all(feature = "pdf-pdfium", not(target_arch = "wasm32")))]
    backends.push("pdfium");
    for backend in backends {
        let mut limited = config(backend);
        limited.security_limits = Some(serde_json::from_value(serde_json::json!({"max_pages": 2})).unwrap());
        assert!(
            extract(Some(1), limited)
                .unwrap_err()
                .to_string()
                .contains("too many pages")
        );
    }
}

#[tokio::test]
async fn single_input_entry_rejects_nonpositive_limits_instead_of_extracting_in_full() {
    use xberg::core::extract::extract_with_input_options;

    for invalid in [0, -1, i64::MIN] {
        let error = extract_with_input_options(input(Some(invalid)), &config("native"))
            .await
            .unwrap_err();
        assert!(matches!(error, xberg::XbergError::Validation { .. }), "{error:?}");
        assert!(error.to_string().contains("pdf_page_limit"), "{error}");
    }
}

#[tokio::test]
async fn mixed_batch_keeps_per_input_limits_and_cached_results_separate() {
    let mut cfg = config("native");
    cfg.use_cache = true;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/repros/blank-page-coverage/empty-middle.pdf");
    let legacy: ExtractInputWithOptions = serde_json::from_value(serde_json::json!({
        "input": { "kind": "uri", "uri": path.to_string_lossy() }
    }))
    .unwrap();
    assert_eq!(legacy.pdf_page_limit, None);
    let mut items = vec![];
    for limit in [Some(1), Some(2), None] {
        let mut uri = legacy.clone();
        uri.pdf_page_limit = limit;
        items.extend([input(limit), uri]);
    }
    let mut first_results = None;
    for _ in 0..2 {
        let batch = xberg::extract_batch_with_input_options(items.clone(), &cfg)
            .await
            .unwrap();
        assert!(batch.errors.is_empty(), "{:?}", batch.errors);
        assert_eq!(batch.results.len(), items.len());
        for (doc, request) in batch.results.iter().zip(&items) {
            let visible = usize::try_from(request.pdf_page_limit.unwrap_or(3)).unwrap();
            assert_eq!(doc.pages.as_ref().unwrap().len(), visible);
            assert_eq!(doc.content.contains("Last page body"), visible == 3);
            assert_eq!(doc.counts.pages, 3);
        }
        let results: Vec<_> = batch
            .results
            .iter()
            .map(|doc| serde_json::json!([doc.content, doc.pages, doc.processing_warnings]))
            .collect();
        if let Some(first_results) = &first_results {
            assert_eq!(&results, first_results);
        } else {
            first_results = Some(results);
        }
    }
}

#[tokio::test]
async fn json_inputs_limit_only_pdfs() {
    let config = config("native");
    let mut text = ExtractInputWithOptions::new(ExtractInput::from_bytes(b"Plain text".to_vec(), "text/plain", None));
    text.pdf_page_limit = Some(1);
    let json = serde_json::to_string(&[input(Some(2)), text]).unwrap();
    let output = xberg::extract_batch_with_input_options_json(&json, &config)
        .await
        .unwrap();
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    assert_eq!(output.results[0].pages.as_ref().unwrap().len(), 2);
    assert_eq!(output.results[1].content.trim(), "Plain text");
    assert!(
        output.results[1]
            .processing_warnings
            .iter()
            .all(|w| w.source != "pdf_page_limit")
    );
}

#[tokio::test]
async fn pipeline_preserves_application_page_count_metadata() {
    let mut doc = xberg::types::internal::InternalDocument::new("text");
    doc.mime_type = "text/plain".into();
    let key = "xberg:internal:pdf-source-page-count";
    doc.metadata.additional.insert(key.into(), 7.into());

    let result = xberg::core::pipeline::run_pipeline(doc, &ExtractionConfig::default())
        .await
        .unwrap();
    assert_eq!(result.counts.pages, 0);
    assert_eq!(result.metadata.additional.get(key), Some(&serde_json::json!(7)));
}
