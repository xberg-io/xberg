use super::test_support::make_doc;
use super::*;
#[cfg(any(feature = "pdf", feature = "ocr"))]
use crate::types::internal::InternalDocument;
use crate::types::internal::{ElementKind, InternalElement};

#[test]
fn test_derive_extraction_result_basic() {
    let mut doc = make_doc("markdown");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Hello world.", 0));

    let result = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);
    assert_eq!(result.content, "Hello world.");
    assert_eq!(result.mime_type, "text/markdown");
    assert!(result.document.is_none());
}

/// The read behind a table serves the page assembly alone, so neither copy of the table in the
/// result keeps it, and the two copies are still stored once. ~keep
#[test]
fn the_result_drops_the_read_behind_each_table() {
    let table = Table {
        cells: vec![vec!["Ada".to_string(), "38".to_string()]],
        ocr_read: crate::types::TableOcrRead(Some(Arc::new(crate::types::OcrTableRead {
            inside: vec!["Ada 38".to_string()],
            ..Default::default()
        }))),
        ..Default::default()
    };
    let mut doc = make_doc("pdf");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Duty list", 0).with_page(1));
    let mut pages = build_pages(&doc, true).expect("the document has a page");
    pages[0].tables = vec![Arc::new(table.clone())];
    doc.prebuilt_pages = Some(pages);
    let on_no_page = Table {
        cells: vec![vec!["Ben".to_string(), "40".to_string()]],
        ..table.clone()
    };
    doc.tables = vec![table, on_no_page];

    let result = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);

    let pages = &result.pages;
    assert_eq!((result.tables.len(), pages[0].tables.len()), (2, 1));
    assert!(result.tables.iter().all(|table| table.ocr_read.0.is_none()));
    assert!(pages[0].tables[0].ocr_read.0.is_none());
    assert!(Arc::ptr_eq(&result.tables[0], &pages[0].tables[0]));
}

#[test]
fn issue_2128_should_locate_all_ten_ocr_pages_in_final_plain_content() {
    assert_final_ocr_page_boundaries("");
}

#[test]
fn issue_2128_should_locate_utf8_ocr_pages_using_byte_offsets() {
    assert_final_ocr_page_boundaries(" — café 東京 🦀");
}

#[test]
fn issue_2128_should_preserve_boundaries_when_page_text_cannot_locate_them() {
    for page_text in [None, Some(""), Some("unmatched page text")] {
        let mut doc = make_doc("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "actual rendered text", 0));
        if let Some(page_text) = page_text {
            let mut page_doc = make_doc("pdf");
            page_doc.push_element(InternalElement::text(ElementKind::Paragraph, page_text, 0).with_page(1));
            doc.prebuilt_pages = build_pages(&page_doc, true);
        }
        doc.metadata.pages = Some(crate::types::PageStructure {
            total_count: 1,
            unit_type: crate::types::PageUnitType::Page,
            boundaries: vec![crate::types::PageBoundary {
                byte_start: 0,
                byte_end: 20,
                page_number: 1,
            }],
            pages: Vec::new(),
        });
        let before = serde_json::to_value(&doc.metadata.pages).unwrap();
        let result = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);
        assert_eq!(result.content, "actual rendered text");
        assert_eq!(serde_json::to_value(&result.metadata.pages).unwrap(), before);
    }
}

#[test]
fn issue_2128_should_match_identical_pages_in_sequence() {
    let mut doc = make_doc("pdf");
    for page in 1..=3 {
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "Repeated café", 0).with_page(page));
        doc.push_element(InternalElement::text(ElementKind::PageBreak, "", 0));
    }
    doc.metadata.pages = Some(crate::types::PageStructure {
        total_count: 3,
        unit_type: crate::types::PageUnitType::Page,
        boundaries: (1..=3)
            .map(|page_number| crate::types::PageBoundary {
                byte_start: 0,
                byte_end: 14,
                page_number,
            })
            .collect(),
        pages: Vec::new(),
    });
    let result = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);
    assert_eq!(result.content, "Repeated café\n\n\nRepeated café\n\n\nRepeated café");
    let boundaries = result.metadata.pages.unwrap().boundaries;
    assert_eq!(boundaries.len(), 3);
    for (index, boundary) in boundaries.iter().enumerate() {
        assert_eq!(boundary.page_number, index as u32 + 1);
        assert_eq!(boundary.byte_start, index * 17);
        assert_eq!(boundary.byte_end, index * 17 + 14);
        assert_eq!(&result.content[boundary.byte_start..boundary.byte_end], "Repeated café");
    }
}

#[test]
fn issue_2128_should_preserve_nonplain_and_renderer_input_metadata() {
    let mut doc = make_doc("pdf");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Page one", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::PageBreak, "", 0));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Page two", 0).with_page(2));
    doc.metadata.pages = Some(crate::types::PageStructure {
        total_count: 2,
        unit_type: crate::types::PageUnitType::Page,
        boundaries: vec![
            crate::types::PageBoundary {
                byte_start: 0,
                byte_end: 8,
                page_number: 1,
            },
            crate::types::PageBoundary {
                byte_start: 10,
                byte_end: 18,
                page_number: 2,
            },
        ],
        pages: Vec::new(),
    });
    let before = serde_json::to_value(&doc.metadata.pages).unwrap();
    let formatted = derive_extraction_result(doc.clone(), false, crate::core::config::OutputFormat::Markdown);
    assert!(formatted.formatted_content.is_some());
    assert_eq!(serde_json::to_value(&formatted.metadata.pages).unwrap(), before);
    let renderer_input = derive_renderer_input(doc.clone());
    assert_eq!(serde_json::to_value(&renderer_input.metadata.pages).unwrap(), before);
    doc.metadata.pages = None;
    let plain = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);
    assert_eq!(
        serde_json::to_value(&plain.metadata.pages).unwrap(),
        serde_json::Value::Null
    );
}

fn assert_final_ocr_page_boundaries(suffix: &str) {
    let mut doc = make_doc("pdf");
    let page_texts: Vec<String> = (1..=10)
        .map(|page| {
            format!(
                "Scanned page {page:02}\nInvoice code 202610{page:02}\nQuantity {} widgets\nTotal {}.50 USD{suffix}",
                page + 20,
                100 + page
            )
        })
        .collect();
    let mut intermediate_offset = 0;
    let boundaries = page_texts
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let page_number = index as u32 + 1;
            doc.push_element(InternalElement::text(ElementKind::Paragraph, text, 0).with_page(page_number));
            doc.push_element(InternalElement::text(ElementKind::PageBreak, "", 0));
            let boundary = crate::types::PageBoundary {
                byte_start: intermediate_offset,
                byte_end: intermediate_offset + text.len(),
                page_number,
            };
            intermediate_offset += text.len() + 2;
            boundary
        })
        .collect();
    doc.metadata.pages = Some(crate::types::PageStructure {
        total_count: 10,
        unit_type: crate::types::PageUnitType::Page,
        boundaries,
        pages: Vec::new(),
    });
    doc.metadata.title = Some("Synthetic OCR invoice batch".to_string());
    doc.prebuilt_pages = build_pages(&doc, true);
    let result = derive_extraction_result(doc, true, crate::core::config::OutputFormat::Plain);
    assert_eq!(result.content, page_texts.join("\n\n\n"));
    assert_eq!(result.metadata.title.as_deref(), Some("Synthetic OCR invoice batch"));
    assert_final_page_slices(&result, &page_texts);
}

fn assert_final_page_slices(result: &ExtractedDocument, expected: &[String]) {
    let structure = result.metadata.pages.as_ref().expect("page metadata");
    assert_eq!(structure.total_count, 10);
    assert_eq!(structure.unit_type, crate::types::PageUnitType::Page);
    let boundaries = &structure.boundaries;
    let pages = &result.pages;
    assert_eq!(boundaries.len(), expected.len());
    assert_eq!(pages.len(), expected.len());
    let mut final_offset = 0;
    for (index, ((boundary, page), text)) in boundaries.iter().zip(pages).zip(expected).enumerate() {
        assert_eq!(page.page_number, index as u32 + 1);
        assert_eq!(page.content, *text);
        assert_eq!(boundary.page_number, page.page_number);
        assert_eq!(
            result.content.get(boundary.byte_start..boundary.byte_end),
            Some(text.as_str()),
            "page {} boundary must slice its complete final rendered text",
            page.page_number
        );
        assert_eq!(boundary.byte_start, final_offset);
        assert_eq!(boundary.byte_end, final_offset + text.len());
        final_offset += text.len() + 3;
    }
    assert_eq!(boundaries.last().unwrap().byte_end, result.content.len());
}

#[test]
fn should_publish_no_ocr_page_failures_as_empty_and_never_serialize_them() {
    let result = derive_extraction_result(make_doc("pdf"), false, crate::core::config::OutputFormat::Plain);

    assert!(result.ocr_page_failures.is_empty());
    let serialized = serde_json::to_value(&result).unwrap();
    assert!(serialized.get("content").is_some());
    assert_eq!(serialized.get("ocr_page_failures"), None);
}

#[test]
fn should_publish_ocr_page_failures_in_the_typed_field_only() {
    let mut document = make_doc("pdf");
    let expected = vec![crate::types::OcrPageFailure {
        page: 2,
        error: "backend timed out".to_string(),
        recovered: false,
    }];
    document.ocr_page_failures = expected.clone();

    let result = derive_extraction_result(document, false, crate::core::config::OutputFormat::Plain);

    assert_eq!(result.ocr_page_failures, expected);
    assert!(!result.metadata.additional.contains_key("ocr_page_failures"));
}

/// The built-in DocTags format produces the registered renderer's output.
#[test]
fn should_render_doctags_output_format_through_the_registry() {
    let mut doc = make_doc("markdown");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Hello world.", 0));
    let expected = crate::rendering::render_doctags(&doc);

    let result = derive_extraction_result(doc, false, crate::core::config::OutputFormat::DocTags);

    assert_eq!(result.formatted_content.as_deref(), Some(expected.as_str()));
    assert!(
        result.processing_warnings.is_empty(),
        "DocTags is a first-class, always-registered format and must never warn: {:?}",
        result.processing_warnings
    );
}

#[test]
fn json_and_doctags_keep_matching_supplied_content() {
    use crate::core::config::OutputFormat;

    for (format, name) in [(OutputFormat::Json, "json"), (OutputFormat::DocTags, "doctags")] {
        let mut doc = make_doc("markdown");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "Hello world.", 0));
        doc.metadata.output_format = Some(name.to_string());
        doc.supplied_content = Some("already rendered".to_string());

        let result = derive_extraction_result(doc, false, format);

        assert_eq!(result.formatted_content.as_deref(), Some("already rendered"));
        assert!(result.processing_warnings.is_empty());
    }
}

#[test]
fn should_render_json_output_format_through_the_registry() {
    let mut doc = make_doc("markdown");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Hello world.", 0));
    let expected = crate::rendering::render_json(&doc);

    let result = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Json);

    assert_eq!(result.formatted_content.as_deref(), Some(expected.as_str()));
    assert!(result.processing_warnings.is_empty());
}

#[test]
fn built_in_json_and_doctags_survive_removal_from_the_registry() {
    use crate::core::config::OutputFormat;
    use crate::plugins::set::PluginSet;

    let plugins = PluginSet::new().unwrap();
    plugins.renderers().write().clear_all().unwrap();
    for (format, render) in [
        (
            OutputFormat::Json,
            crate::rendering::render_json as fn(&InternalDocument) -> String,
        ),
        (
            OutputFormat::DocTags,
            crate::rendering::render_doctags as fn(&InternalDocument) -> String,
        ),
    ] {
        let mut doc = make_doc("markdown");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "Hello world.", 0));
        let expected = render(&doc);
        let result = derive_extraction_result_in(&plugins, doc, false, format);
        assert_eq!(result.formatted_content.as_deref(), Some(expected.as_str()));
        assert!(result.processing_warnings.is_empty());
    }
}

/// #208: requesting a custom output format with no matching renderer must
/// leave a `ProcessingWarning` behind — `tracing::warn!` alone is invisible
/// to API and binding consumers, who have no other way to learn that the
/// requested format ("markdwon", a typo) was not actually produced.
#[test]
fn test_derive_extraction_result_unregistered_custom_format_emits_processing_warning() {
    let mut doc = make_doc("markdown");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Hello world.", 0));

    let result = derive_extraction_result(
        doc,
        false,
        crate::core::config::OutputFormat::Custom("markdwon".to_string()),
    );

    assert!(
        result.formatted_content.is_none(),
        "no renderer is registered for 'markdwon'"
    );
    assert_eq!(result.processing_warnings.len(), 1);
    assert_eq!(result.processing_warnings[0].source, "output-format");
    assert!(
        result.processing_warnings[0].message.contains("markdwon"),
        "warning must name the requested format: {}",
        result.processing_warnings[0].message
    );
}

#[test]
fn should_not_mask_epub_custom_renderer_failure_with_supplied_content() {
    let mut document = make_doc("epub");
    document.push_element(InternalElement::text(ElementKind::Paragraph, "element text", 0));
    document.supplied_content = Some("stale custom output".to_string());
    document.metadata.output_format = Some("missing-epub-renderer".to_string());

    let result = derive_extraction_result(
        document,
        false,
        crate::core::config::OutputFormat::Custom("missing-epub-renderer".to_string()),
    );

    assert!(result.formatted_content.is_none());
    assert!(
        result
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains("missing-epub-renderer"))
    );
}

#[test]
fn should_keep_elements_authoritative_for_non_epub_plain_documents() {
    let mut document = make_doc("markdown");
    document.push_element(InternalElement::text(ElementKind::Paragraph, "element text", 0));
    document.supplied_content = Some("unrelated pre-render".to_string());
    document.metadata.output_format = Some("plain".to_string());

    let result = derive_extraction_result(document, false, crate::core::config::OutputFormat::Plain);

    assert_eq!(result.content, "element text");
}

#[test]
fn should_render_epub_json_and_html_without_truncating_syntax() {
    let mut document = make_doc("epub");
    document.push_element(InternalElement::text(ElementKind::Paragraph, "bounded text", 0));

    let json = derive_extraction_result(document.clone(), false, crate::core::config::OutputFormat::Json);
    let html = derive_extraction_result(document, false, crate::core::config::OutputFormat::Html);

    serde_json::from_str::<serde_json::Value>(json.formatted_content.as_deref().expect("JSON output"))
        .expect("EPUB JSON output must remain valid");
    let html = html.formatted_content.expect("HTML output");
    assert!(html.contains("bounded text"));
    assert!(html.contains("</p>"));
}

/// A custom output format with a registered renderer must produce no
/// output-format warning at all.
#[test]
fn test_derive_extraction_result_registered_custom_format_emits_no_warning() {
    struct UppercaseRenderer;
    impl crate::plugins::Plugin for UppercaseRenderer {
        fn name(&self) -> &str {
            "shout-259"
        }
    }
    impl crate::plugins::Renderer for UppercaseRenderer {
        fn render_result(&self, result: &crate::types::ExtractedDocument) -> crate::Result<String> {
            Ok(result.content.to_uppercase())
        }
    }
    crate::plugins::register_renderer(std::sync::Arc::new(UppercaseRenderer)).unwrap();

    let mut doc = make_doc("markdown");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Hello world.", 0));

    let result = derive_extraction_result(
        doc,
        false,
        crate::core::config::OutputFormat::Custom("shout-259".to_string()),
    );

    assert_eq!(result.formatted_content.as_deref(), Some("HELLO WORLD."));
    assert!(
        result.processing_warnings.is_empty(),
        "a successful custom render must not warn: {:?}",
        result.processing_warnings
    );

    crate::plugins::unregister_renderer("shout-259").unwrap();
}

/// A registered renderer that takes a built-in name serves the format variant too, for `content`
/// and in place of the per-page rendering.
#[test]
fn a_renderer_registered_under_a_built_in_name_serves_that_format() {
    use crate::core::config::OutputFormat;

    struct Replacement;
    impl crate::plugins::Plugin for Replacement {
        fn name(&self) -> &str {
            "djot"
        }
    }
    impl crate::plugins::Renderer for Replacement {
        fn render_result(&self, _result: &crate::types::ExtractedDocument) -> crate::Result<String> {
            Ok("replacement".to_string())
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if !runs_in_child("a_renderer_registered_under_a_built_in_name_serves_that_format") {
        return;
    }
    crate::plugins::replace_renderer(std::sync::Arc::new(Replacement)).unwrap();
    let paged_fixture = || {
        let mut doc = two_page_fixture();
        doc.prebuilt_pages = build_pages(&doc, true);
        doc
    };
    let page_contents = |result: &crate::types::ExtractedDocument| {
        let pages = &result.pages;
        pages.iter().map(|page| page.content.clone()).collect::<Vec<_>>()
    };
    // The replacement renders no pages, so each page keeps the text the extractor gave it.
    let extracted_pages: Vec<String> = paged_fixture()
        .prebuilt_pages
        .expect("per-page content")
        .into_iter()
        .map(|page| page.content)
        .collect();
    assert_eq!(extracted_pages.len(), 2);
    assert!(!extracted_pages[0].contains("# Stock"), "{extracted_pages:?}");

    let result = derive_extraction_result(paged_fixture(), false, OutputFormat::Djot);

    assert_eq!(result.formatted_content.as_deref(), Some("replacement"));
    assert_eq!(page_contents(&result), extracted_pages);
    let result = crate::core::pipeline::apply_output_format(result, OutputFormat::Djot);
    assert_eq!(result.metadata.output_format.as_deref(), Some("djot"));
}

#[test]
fn a_failing_replacement_of_a_built_in_renderer_is_reported_as_a_downgrade() {
    use crate::core::config::OutputFormat;

    struct Failing;
    impl crate::plugins::Plugin for Failing {
        fn name(&self) -> &str {
            "djot"
        }
    }
    impl crate::plugins::Renderer for Failing {
        fn render_result(&self, _result: &crate::types::ExtractedDocument) -> crate::Result<String> {
            Err(crate::XbergError::validation("no output"))
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if !runs_in_child("a_failing_replacement_of_a_built_in_renderer_is_reported_as_a_downgrade") {
        return;
    }
    crate::plugins::replace_renderer(std::sync::Arc::new(Failing)).unwrap();

    let result = derive_extraction_result(two_page_fixture(), false, OutputFormat::Djot);

    assert_eq!(result.formatted_content, None);
    let plain = result.content.clone();
    let result = crate::core::pipeline::apply_output_format(result, OutputFormat::Djot);
    assert!(result.output_format_downgraded);
    assert_eq!(result.metadata.output_format.as_deref(), Some("plain"));
    assert_eq!(result.content, plain);
}

/// Regression test mirroring the OCR backend registry's self-heal
/// (`plugins::ocr::ensure_ocr_backends_initialized`): `clear_renderers()` (called here to
/// simulate a sibling test, or any consumer resetting the plugin lifecycle) empties the
/// global renderer registry, including the built-ins. Before
/// `crate::plugins::ensure_renderers_initialized()` was wired into the registry dispatch of
/// `derive_extraction_result`, a subsequent `Custom("markdown")` render found nothing
/// registered and silently fell back to plain text with a warning, even though
/// "markdown" is a built-in that must always be available. Delete the
/// `ensure_renderers_initialized()` call in `compute_registry_formatted_content` to
/// verify this test fails without the fix.
#[test]
fn should_reseed_builtin_renderers_after_global_registry_cleared() {
    #[cfg(not(target_arch = "wasm32"))]
    if !runs_in_child("should_reseed_builtin_renderers_after_global_registry_cleared") {
        return;
    }
    crate::plugins::clear_renderers().unwrap();
    assert!(
        crate::plugins::list_renderers().unwrap().is_empty(),
        "precondition: the global renderer registry must be empty after clear_renderers()"
    );

    let mut doc = make_doc("markdown");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Hello world.", 0));
    let expected = crate::rendering::render_markdown(&doc);

    let result = derive_extraction_result(
        doc,
        false,
        crate::core::config::OutputFormat::Custom("markdown".to_string()),
    );

    assert_eq!(
        result.formatted_content.as_deref(),
        Some(expected.as_str()),
        "the built-in 'markdown' renderer must self-heal back into the registry after a clear"
    );
    assert!(
        result.processing_warnings.is_empty(),
        "a healed built-in render must not warn: {:?}",
        result.processing_warnings
    );
}

#[cfg(not(target_arch = "wasm32"))]
fn runs_in_child(test: &str) -> bool {
    const CHILD_VARIABLE: &str = "XBERG_RENDERER_RESEED_CHILD";
    let test_name = format!("extraction::derive::tests_extraction_result::{test}");
    if std::env::var(CHILD_VARIABLE).as_deref() == Ok(test_name.as_str()) {
        return true;
    }
    // ~keep Other parallel tests initialize the global renderers, which would undo the clear.
    let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args(["--exact", test_name.as_str(), "--nocapture"])
        .env(CHILD_VARIABLE, &test_name)
        .output()
        .expect("isolated renderer registry test");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected_test = format!("test {test_name} ... ok");
    assert!(
        output.status.success()
            && stdout.lines().any(|line| line == expected_test)
            && stdout.contains("test result: ok. 1 passed; 0 failed;"),
        "renderer child must execute exactly one successful test:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

/// #259: `code_intelligence` must surface the tree-sitter-derived
/// `FormatMetadata::Code` payload instead of being hardcoded to `None`, even
/// for an `InternalDocument` that never went through `CodeExtractor` (so has
/// no `InternalDocument::code_intelligence`) — the
/// fallback path serializes `CodeMetadata` directly. See
/// `test_derive_extraction_result_prefers_full_process_result_over_code_metadata`
/// for the primary, `CodeExtractor`-shaped path.
#[cfg(feature = "tree-sitter")]
#[test]
fn test_derive_extraction_result_populates_code_intelligence_from_code_metadata() {
    use crate::types::metadata::{CodeChunkInfo, CodeMetadata, FormatMetadata};

    let mut doc = make_doc("code");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "fn main() {}", 0));
    doc.metadata.format = Some(FormatMetadata::Code(CodeMetadata {
        chunks: vec![CodeChunkInfo {
            text: "fn main() {}".to_string(),
            context_path: vec!["main".to_string()],
            node_types: vec!["function_definition".to_string()],
            byte_start: 0,
            byte_end: 12,
        }],
        data: None,
    }));

    let result = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);

    let code_intelligence = result
        .code_intelligence
        .expect("code_intelligence must be populated when FormatMetadata::Code is present");
    assert_eq!(
        code_intelligence["chunks"][0]["context_path"][0],
        serde_json::json!("main")
    );
}

/// #259: when the document carries the full serialized
/// `tree_sitter_language_pack::ProcessResult` (as `CodeExtractor` populates it), derivation
/// must prefer that full payload over the `CodeMetadata`-only fallback.
#[cfg(feature = "tree-sitter")]
#[test]
fn test_derive_extraction_result_prefers_full_process_result_over_code_metadata() {
    use crate::types::metadata::{CodeMetadata, FormatMetadata};

    let mut doc = make_doc("code");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "def f(): pass", 0));
    doc.metadata.format = Some(FormatMetadata::Code(CodeMetadata::default()));
    doc.code_intelligence = Some(serde_json::json!({"language": "python", "metrics": {"total_lines": 1}}));

    let result = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);

    assert_eq!(
        result.code_intelligence,
        Some(serde_json::json!({"language": "python", "metrics": {"total_lines": 1}}))
    );
    assert!(result.metadata.additional.is_empty());
}

#[cfg(feature = "tree-sitter")]
#[test]
fn test_derive_extraction_result_code_intelligence_none_without_code_metadata() {
    let mut doc = make_doc("markdown");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Hello world.", 0));

    let result = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);
    assert!(result.code_intelligence.is_none());
}

#[cfg(any(feature = "pdf", feature = "ocr"))]
#[test]
fn test_derive_extraction_result_with_structure() {
    let mut doc = make_doc("pdf");
    doc.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "Title", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Body.", 1).with_page(1));

    let result = derive_extraction_result(doc, true, crate::core::config::OutputFormat::Plain);
    assert!(result.document.is_some());
    let ds = result.document.unwrap();
    assert!(ds.validate().is_ok());
    assert_eq!(ds.source_format.as_deref(), Some("pdf"));
}

#[cfg(any(feature = "pdf", feature = "ocr"))]
#[test]
fn test_source_format_cow_owned_propagates() {
    let owned: std::borrow::Cow<'static, str> = std::borrow::Cow::Owned("epub".to_string());
    let mut doc = InternalDocument::new(owned);
    doc.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "Ch1", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Body.", 1).with_page(1));

    let result = derive_extraction_result(doc, true, crate::core::config::OutputFormat::Plain);
    let ds = result.document.unwrap();
    assert_eq!(ds.source_format.as_deref(), Some("epub"));
}

#[test]
fn test_derive_extraction_result_promotes_extraction_method() {
    let mut doc = make_doc("pdf");
    doc.metadata.additional.insert(
        Cow::Borrowed("extraction_method"),
        serde_json::Value::String("mixed".to_string()),
    );
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Hello world.", 0));

    let result = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);
    assert_eq!(result.extraction_method, Some(ExtractionMethod::Mixed));
}

#[test]
fn test_derive_extraction_result_ignores_unknown_extraction_method() {
    let mut doc = make_doc("pdf");
    doc.metadata.additional.insert(
        Cow::Borrowed("extraction_method"),
        serde_json::Value::String("native_ole".to_string()),
    );
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Hello world.", 0));

    let result = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);
    assert_eq!(result.extraction_method, None);
}

/// Pages with a heading element must render `# Heading` when output_format=Markdown.
///
/// Before the fix, `PageContent.content` always contained raw element text ("Introduction"),
/// not the formatted representation ("# Introduction"). This tests the full pipeline
/// state as seen by callers (derive + apply_output_format).
#[cfg(any(
    feature = "ocr",
    feature = "office",
    feature = "pdf",
    paddle_ocr,
    feature = "xml",
    feature = "hwpx",
    feature = "quality",
    feature = "chunking"
))]
#[test]
fn page_content_markdown_heading_is_formatted() {
    let mut doc = make_doc("docx");
    doc.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "Introduction", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Body text here.", 0).with_page(1));

    let raw = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Markdown);
    let result = crate::core::pipeline::apply_output_format(raw, crate::core::config::OutputFormat::Markdown);

    let pages = result.pages;
    assert_eq!(pages.len(), 1);

    assert!(
        result.content.contains("# Introduction"),
        "full content must have markdown heading, got: {:?}",
        result.content,
    );
    assert!(
        pages[0].content.contains("# Introduction"),
        "page content must use markdown heading format, got: {:?}",
        pages[0].content,
    );
    assert!(
        !pages[0].content.trim_start().starts_with("Introduction"),
        "page content must not start with bare heading text without '#', got: {:?}",
        pages[0].content,
    );
}

/// Plain output must leave page content as raw element text — no regressions.
#[cfg(any(
    feature = "ocr",
    feature = "office",
    feature = "pdf",
    paddle_ocr,
    feature = "xml",
    feature = "hwpx",
    feature = "quality",
    feature = "chunking"
))]
#[test]
fn page_content_plain_format_unchanged() {
    let mut doc = make_doc("docx");
    doc.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "Introduction", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Body text here.", 0).with_page(1));

    let raw = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);
    let result = crate::core::pipeline::apply_output_format(raw, crate::core::config::OutputFormat::Plain);

    let pages = result.pages;
    assert_eq!(pages.len(), 1);

    assert!(
        !pages[0].content.contains("# Introduction"),
        "plain-format page content must not contain markdown heading prefix, got: {:?}",
        pages[0].content,
    );
    assert!(
        pages[0].content.contains("Introduction"),
        "plain-format page content must still contain the heading text, got: {:?}",
        pages[0].content,
    );
}

/// Each page's formatted content must only contain that page's elements.
#[cfg(any(
    feature = "ocr",
    feature = "office",
    feature = "pdf",
    paddle_ocr,
    feature = "xml",
    feature = "hwpx",
    feature = "quality",
    feature = "chunking"
))]
#[test]
fn page_content_per_page_isolation() {
    let mut doc = make_doc("docx");
    doc.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "Chapter One", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Content of page one.", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "Chapter Two", 0).with_page(2));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Content of page two.", 0).with_page(2));

    let raw = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Markdown);
    let result = crate::core::pipeline::apply_output_format(raw, crate::core::config::OutputFormat::Markdown);

    let pages = result.pages;
    assert_eq!(pages.len(), 2);

    let p1 = pages.iter().find(|p| p.page_number == 1).expect("page 1");
    let p2 = pages.iter().find(|p| p.page_number == 2).expect("page 2");

    assert!(
        !p1.content.contains("Chapter Two"),
        "page 1 must not bleed page 2's content, got: {:?}",
        p1.content,
    );
    assert!(
        !p2.content.contains("Chapter One"),
        "page 2 must not include page 1's content, got: {:?}",
        p2.content,
    );
    assert!(
        p1.content.contains("# Chapter One"),
        "page 1 heading must be markdown-formatted, got: {:?}",
        p1.content,
    );
    assert!(
        p2.content.contains("# Chapter Two"),
        "page 2 heading must be markdown-formatted, got: {:?}",
        p2.content,
    );
}

/// List items must render as `- item` in markdown output, not bare text.
#[cfg(any(
    feature = "ocr",
    feature = "office",
    feature = "pdf",
    paddle_ocr,
    feature = "xml",
    feature = "hwpx",
    feature = "quality",
    feature = "chunking"
))]
#[test]
fn page_content_markdown_list_items_formatted() {
    let mut doc = make_doc("docx");
    doc.push_element(InternalElement::text(ElementKind::ListStart { ordered: false }, "", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::ListItem { ordered: false }, "First item", 1).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::ListItem { ordered: false }, "Second item", 1).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::ListEnd, "", 0).with_page(1));

    let raw = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Markdown);
    let result = crate::core::pipeline::apply_output_format(raw, crate::core::config::OutputFormat::Markdown);

    let pages = result.pages;
    assert_eq!(pages.len(), 1);

    assert!(
        pages[0].content.contains("- First item") || pages[0].content.contains("* First item"),
        "page content must use markdown list syntax, got: {:?}",
        pages[0].content,
    );
    assert!(
        pages[0].content.contains("- Second item") || pages[0].content.contains("* Second item"),
        "page content must use markdown list syntax for all items, got: {:?}",
        pages[0].content,
    );
}

/// HTML output must render headings as `<h1>` tags, not bare text.
#[cfg(any(
    feature = "ocr",
    feature = "office",
    feature = "pdf",
    paddle_ocr,
    feature = "xml",
    feature = "hwpx",
    feature = "quality",
    feature = "chunking"
))]
#[test]
fn page_content_html_format_renders_headings() {
    let mut doc = make_doc("docx");
    doc.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "Title", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Body.", 0).with_page(1));

    let raw = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Html);
    let result = crate::core::pipeline::apply_output_format(raw, crate::core::config::OutputFormat::Html);

    let pages = result.pages;
    assert_eq!(pages.len(), 1);

    assert!(
        pages[0].content.contains("<h1"),
        "html-format page content must contain heading markup, got: {:?}",
        pages[0].content,
    );
    assert!(
        !pages[0].content.trim_start().starts_with("Title\n"),
        "html-format page content must not be bare plain text, got: {:?}",
        pages[0].content,
    );
}

/// Prebuilt pages whose page_number has no matching page-tagged elements must
/// be returned unchanged. This is the normal path for native PDF extraction,
/// OCR on images, and Excel/PPTX where the extractor sets prebuilt_pages but
/// does not attach page numbers to individual InternalElements.
#[test]
fn page_content_prebuilt_pages_no_page_elements_unchanged() {
    let mut doc = make_doc("pdf");
    doc.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "Title", 0));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Body.", 0));
    doc.prebuilt_pages = Some(vec![crate::types::page::PageContent {
        page_number: 1,
        content: "Native PDF page content.".to_string(),
        tables: vec![],
        image_indices: vec![],
        image_preprocessing: None,
        hierarchy: None,
        is_blank: None,
        layout_regions: Vec::new(),
        speaker_notes: None,
        section_name: None,
        sheet_name: None,
        ocr_confidence: None,
        native_content: None,
        geometry: None,
        viewports: Vec::new(),
    }]);

    let raw = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Markdown);
    let result = crate::core::pipeline::apply_output_format(raw, crate::core::config::OutputFormat::Markdown);

    let pages = result.pages;
    assert_eq!(pages.len(), 1);
    assert_eq!(
        pages[0].content, "Native PDF page content.",
        "prebuilt content must not be overwritten when no elements are page-tagged, got: {:?}",
        pages[0].content,
    );
}

/// Custom extractors may supply tables only on prebuilt pages, absent globally.
#[test]
fn page_content_prebuilt_page_only_tables_are_preserved() {
    let mut doc = make_doc("custom");
    let table = std::sync::Arc::new(crate::types::Table {
        page_number: 7,
        cells: vec![vec!["page-only value".to_string()]],
        ..Default::default()
    });
    let page: crate::types::PageContent = serde_json::from_value(serde_json::json!({
        "page_number": 7, "content": "Custom page", "tables": [table.as_ref()], "image_indices": []
    }))
    .unwrap();
    doc.prebuilt_pages = Some(vec![page]);
    let result = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);
    assert!(result.tables.is_empty());
    let pages = result.pages;
    assert_eq!(pages[0].page_number, 7);
    assert_eq!(
        serde_json::to_value(pages[0].tables[0].as_ref()).unwrap(),
        serde_json::json!(table.as_ref())
    );
}

/// A page whose page_number appears in prebuilt_pages but has no matching
/// page-tagged elements must keep its original content unchanged. This covers the
/// per-page early-return branch inside apply_page_content_format.
#[cfg(any(
    feature = "ocr",
    feature = "office",
    feature = "pdf",
    paddle_ocr,
    feature = "xml",
    feature = "hwpx",
    feature = "quality",
    feature = "chunking"
))]
#[test]
fn page_content_page_without_matching_elements_unchanged() {
    let mut doc = make_doc("docx");
    doc.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "Chapter", 0).with_page(1));
    doc.prebuilt_pages = Some(vec![
        crate::types::page::PageContent {
            page_number: 1,
            content: "Page 1 plain".to_string(),
            tables: vec![],
            image_indices: vec![],
            image_preprocessing: None,
            hierarchy: None,
            is_blank: None,
            layout_regions: Vec::new(),
            speaker_notes: None,
            section_name: None,
            sheet_name: None,
            ocr_confidence: None,
            native_content: None,
            geometry: None,
            viewports: Vec::new(),
        },
        crate::types::page::PageContent {
            page_number: 2,
            content: "Page 2 native content.".to_string(),
            tables: vec![],
            image_indices: vec![],
            image_preprocessing: None,
            hierarchy: None,
            is_blank: None,
            layout_regions: Vec::new(),
            speaker_notes: None,
            section_name: None,
            sheet_name: None,
            ocr_confidence: None,
            native_content: None,
            geometry: None,
            viewports: Vec::new(),
        },
    ]);

    let raw = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Markdown);
    let result = crate::core::pipeline::apply_output_format(raw, crate::core::config::OutputFormat::Markdown);

    let pages = result.pages;
    assert_eq!(pages.len(), 2);

    let p2 = pages.iter().find(|p| p.page_number == 2).expect("page 2");
    assert_eq!(
        p2.content, "Page 2 native content.",
        "page with no matching elements must keep its original content, got: {:?}",
        p2.content,
    );
    let p1 = pages.iter().find(|p| p.page_number == 1).expect("page 1");
    assert!(
        p1.content.contains("# Chapter"),
        "page 1 must still be markdown-formatted, got: {:?}",
        p1.content,
    );
}

/// OutputFormat::Json: result.content is rendered JSON but pages keep raw extracted
/// text. The asymmetry is intentional — splitting JSON into per-page sub-objects
/// would produce malformed fragments. The comment in apply_page_content_format
/// explains the rationale; this test locks the observable contract.
#[cfg(any(
    feature = "ocr",
    feature = "office",
    feature = "pdf",
    paddle_ocr,
    feature = "xml",
    feature = "hwpx",
    feature = "quality",
    feature = "chunking"
))]
#[test]
fn page_content_json_format_pages_stay_raw() {
    let mut doc = make_doc("docx");
    doc.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "Title", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Body.", 0).with_page(1));

    let raw = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Json);
    let result = crate::core::pipeline::apply_output_format(raw, crate::core::config::OutputFormat::Json);

    assert!(
        result.content.contains('"'),
        "json format must produce JSON-structured result.content, got: {:?}",
        result.content,
    );
    let pages = result.pages;
    assert_eq!(pages.len(), 1);
    assert!(
        !pages[0].content.starts_with('{'),
        "page content must not be JSON-structured, got: {:?}",
        pages[0].content,
    );
    assert!(
        pages[0].content.contains("Title") || pages[0].content.contains("Body"),
        "page content must contain raw extracted text, got: {:?}",
        pages[0].content,
    );
}

/// Markdown pages split the single document rendering: no page repeats another page's
/// text, and each page keeps the format and trailing newline of the full rendering.
#[test]
fn formatted_pages_markdown_splits_rendered_content_per_page() {
    let mut doc = make_doc("pdf");
    doc.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "Chapter One", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Body one.", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "Chapter Two", 0).with_page(2));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Body two.", 0).with_page(2));

    let raw = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Markdown);
    let result = crate::core::pipeline::apply_output_format(raw, crate::core::config::OutputFormat::Markdown);
    assert_eq!(
        result.content,
        "# Chapter One\n\nBody one.\n\n# Chapter Two\n\nBody two.\n"
    );
    let pages = result.pages;
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[0].content, "# Chapter One\n\nBody one.\n");
    assert_eq!(pages[1].content, "# Chapter Two\n\nBody two.\n");
}

/// An ordered list that crosses a page boundary keeps its document-wide numbering in
/// each page slice instead of restarting at 1 on every page.
#[test]
fn formatted_pages_ordered_list_keeps_numbering_across_pages() {
    let mut doc = make_doc("pdf");
    doc.push_element(InternalElement::text(ElementKind::ListStart { ordered: true }, "", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::ListItem { ordered: true }, "one", 1).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::ListItem { ordered: true }, "two", 1).with_page(2));
    doc.push_element(InternalElement::text(ElementKind::ListItem { ordered: true }, "three", 1).with_page(2));
    doc.push_element(InternalElement::text(ElementKind::ListEnd, "", 0));

    let raw = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Markdown);
    let result = crate::core::pipeline::apply_output_format(raw, crate::core::config::OutputFormat::Markdown);
    let pages = result.pages;
    assert_eq!(pages[0].content, "1. one\n");
    assert_eq!(pages[1].content, "2. two\n3. three\n");
}

/// Footnote definitions are rendered once in the document and appear only on the page
/// that owns the definition; every page still carries the reference marker.
#[test]
fn formatted_pages_footnote_definition_is_deduplicated_across_pages() {
    let mut doc = make_doc("pdf");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "First", 0).with_page(1));
    let mut ref_one = InternalElement::text(ElementKind::FootnoteRef, "1", 0).with_page(1);
    ref_one.anchor = Some("fn1".to_string());
    doc.push_element(ref_one);
    let mut def = InternalElement::text(ElementKind::FootnoteDefinition, "Note.", 0).with_page(1);
    def.anchor = Some("fn1".to_string());
    def.layer = crate::types::document_structure::ContentLayer::Footnote;
    doc.push_element(def);
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Second", 0).with_page(2));
    let mut ref_two = InternalElement::text(ElementKind::FootnoteRef, "1", 0).with_page(2);
    ref_two.anchor = Some("fn1".to_string());
    doc.push_element(ref_two);

    let raw = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Markdown);
    let result = crate::core::pipeline::apply_output_format(raw, crate::core::config::OutputFormat::Markdown);
    assert_eq!(
        result.content.matches("[^1]:").count(),
        1,
        "one definition: {:?}",
        result.content
    );
    let pages = result.pages;
    assert!(pages[0].content.contains("First[^1]"), "page 1: {:?}", pages[0].content);
    assert!(
        pages[0].content.contains("[^1]:"),
        "page 1 owns the definition: {:?}",
        pages[0].content
    );
    assert!(
        pages[1].content.contains("Second[^1]"),
        "page 2: {:?}",
        pages[1].content
    );
    assert!(
        !pages[1].content.contains("[^1]:"),
        "definition is not repeated: {:?}",
        pages[1].content
    );
}

/// HTML and Djot keep their own formats in page slices from the single rendering.
#[test]
fn formatted_pages_html_and_djot_split_rendered_content() {
    for (format, expected_p1_prefix, expected_p2_prefix) in [
        (crate::core::config::OutputFormat::Html, "<h1>One</h1>", "<h1>Two</h1>"),
        (crate::core::config::OutputFormat::Djot, "# One", "# Two"),
    ] {
        let mut doc = make_doc("pdf");
        doc.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "One", 0).with_page(1));
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "First body.", 0).with_page(1));
        doc.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "Two", 0).with_page(2));
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "Second body.", 0).with_page(2));

        let raw = derive_extraction_result(doc, false, format.clone());
        let result = crate::core::pipeline::apply_output_format(raw, format);
        let pages = result.pages;
        assert_eq!(pages.len(), 2);
        assert!(
            pages[0].content.starts_with(expected_p1_prefix),
            "{:?}",
            pages[0].content
        );
        assert!(
            pages[1].content.starts_with(expected_p2_prefix),
            "{:?}",
            pages[1].content
        );
        assert!(!pages[0].content.contains("Second body"), "{:?}", pages[0].content);
        assert!(!pages[1].content.contains("First body"), "{:?}", pages[1].content);
    }
}

/// When a page's last element is shaped so an inline marker could change comrak's
/// escaping (a paragraph ending in emphasis), the derivation falls back to rendering
/// pages separately and still produces formatted page content.
#[test]
fn formatted_pages_fall_back_when_marker_would_alter_escaping() {
    let mut doc = make_doc("pdf");
    let annotation = crate::types::document_structure::TextAnnotation {
        start: 0,
        end: 4,
        kind: crate::types::document_structure::AnnotationKind::Bold,
    };
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Bold", 0).with_page(1));
    doc.elements.last_mut().unwrap().annotations.push(annotation);
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Second page.", 0).with_page(2));

    let raw = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Markdown);
    let result = crate::core::pipeline::apply_output_format(raw, crate::core::config::OutputFormat::Markdown);
    let pages = result.pages;
    assert_eq!(pages[0].content, "**Bold**\n");
    assert_eq!(pages[1].content, "Second page.\n");
}

/// A code block ending a page keeps its fence and still splits cleanly, and a table on the
/// next page keeps its rows.
#[test]
fn formatted_pages_split_code_and_table_boundaries() {
    let mut doc = make_doc("pdf");
    doc.push_element(InternalElement::text(ElementKind::Code, "fn main() {}", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0).with_page(2));
    doc.tables.push(crate::types::Table {
        cells: vec![
            vec!["A".to_string(), "B".to_string()],
            vec!["1".to_string(), "2".to_string()],
        ],
        page_number: 2,
        ..Default::default()
    });

    let raw = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Markdown);
    let result = crate::core::pipeline::apply_output_format(raw, crate::core::config::OutputFormat::Markdown);
    let pages = result.pages;
    assert_eq!(pages[0].content, "```\nfn main() {}\n```\n");
    assert!(pages[1].content.contains("| A | B |"), "{:?}", pages[1].content);
    assert_eq!(result.content.matches("fn main() {}").count(), 1);
}

/// A document holding the internal marker delimiters falls back to the unmarked rendering
/// rather than treating document text as a boundary.
#[test]
fn formatted_pages_fall_back_when_document_holds_marker_delimiters() {
    let marker_text = "text \u{F8E0}M0\u{F8E1} kept";
    let mut doc = make_doc("pdf");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, marker_text, 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "Second page.", 0).with_page(2));

    let raw = derive_extraction_result(doc, false, crate::core::config::OutputFormat::Markdown);
    let result = crate::core::pipeline::apply_output_format(raw, crate::core::config::OutputFormat::Markdown);
    assert!(result.content.contains(marker_text), "{:?}", result.content);
    let pages = result.pages;
    assert!(pages[0].content.contains(marker_text), "{:?}", pages[0].content);
    assert_eq!(pages[1].content, "Second page.\n");
}

/// Two pages with a heading, a table and a footnote.
fn two_page_fixture() -> crate::types::internal::InternalDocument {
    let mut builder = crate::types::internal_builder::InternalDocumentBuilder::new("test");
    builder.push_heading(1, "Stock", Some(1), None);
    builder.push_paragraph("First page body.", Vec::new(), Some(1), None);
    builder.push_footnote_ref("1", "note", Some(1));
    builder.push_footnote_definition("Counted in May.", "note", Some(1));
    builder.push_page_break();
    let cells = vec![
        vec!["Item".to_string(), "Count".to_string()],
        vec!["Bolt".to_string(), "4".to_string()],
    ];
    builder.push_table_from_cells(&cells, Some(2), None);
    builder.push_paragraph("Second page body.", Vec::new(), Some(2), None);
    builder.build()
}

/// The bytes of every built-in output format are those of its rendering function, whether the
/// format is asked for as a variant or by its renderer name.
#[test]
fn built_in_output_formats_give_the_bytes_of_their_rendering_functions() {
    use crate::core::config::OutputFormat;
    use crate::types::internal::InternalDocument;

    let mut reference = two_page_fixture();
    resolve_relationships(&mut reference);
    let custom = |name: &str| OutputFormat::Custom(name.to_string());
    type Render = fn(&InternalDocument) -> String;
    let cases: [(OutputFormat, Render); 12] = [
        (OutputFormat::Markdown, crate::rendering::render_markdown),
        (OutputFormat::Djot, crate::rendering::render_djot),
        (OutputFormat::Html, crate::rendering::render_html),
        (OutputFormat::Json, crate::rendering::render_json),
        (OutputFormat::DocTags, crate::rendering::render_doctags),
        (custom("markdown"), crate::rendering::render_markdown),
        (custom("json"), crate::rendering::render_json),
        (custom("djot"), crate::rendering::render_djot),
        (custom("html"), crate::rendering::render_html),
        (custom("doctags"), crate::rendering::render_doctags),
        (custom("dot"), crate::rendering::render_dot),
        (custom("plain"), crate::rendering::render_plain),
    ];

    for (format, render) in cases {
        let result = derive_extraction_result(two_page_fixture(), false, format.clone());

        assert_eq!(result.formatted_content, Some(render(&reference)), "{format:?}");
    }
}
