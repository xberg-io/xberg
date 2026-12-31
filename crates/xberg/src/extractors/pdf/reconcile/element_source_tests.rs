use super::*;
use crate::core::config::OcrConfig;
use crate::types::internal::{ElementKind, InternalElement};

const WORDS: &str = "alpha bravo charlie delta echo foxtrot golf hotel";

fn config_with_backend(backend: &str) -> ExtractionConfig {
    ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: backend.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn state(extraction_method: ExtractionMethod) -> PageContentState {
    PageContentState {
        text: WORDS.to_string(),
        extraction_method,
        tables: Vec::new(),
        page_contents: None,
        boundaries: None,
        native_document: None,
        footer_folios: Vec::new(),
        annotation_text_fallback: None,
        images: None,
        layout: MarkdownLayout {
            #[cfg(feature = "layout-detection")]
            images: None,
            #[cfg(feature = "layout-detection")]
            hints: None,
            #[cfg(feature = "layout-detection")]
            acceleration_override: None,
            #[cfg(feature = "layout-detection")]
            detections: None,
            #[cfg(feature = "layout-detection")]
            gate_decisions: None,
            #[cfg(feature = "layout-detection")]
            warning: None,
            #[cfg(feature = "layout-detection")]
            glyph_drop_warnings: Vec::new(),
            #[cfg(feature = "layout-detection")]
            rendered_pages: Vec::new(),
            #[cfg(feature = "layout-detection")]
            degraded_pages: Vec::new(),
            #[cfg(all(
                feature = "layout-detection",
                any(feature = "formula-recognition", feature = "liter-llm")
            ))]
            native_only: None,
        },
        routing: OcrRoutingState::default(),
        tables_from_ocr: false,
        selector_boundaries: None,
    }
}

#[test]
fn should_name_the_vlm_only_for_a_whole_document_read_by_the_vlm_backend() {
    let vlm = config_with_backend(crate::plugins::registry::VLM);
    let tesseract = config_with_backend(crate::plugins::registry::TESSERACT);

    assert_eq!(ocr_element_source(ExtractionMethod::Ocr, &vlm), ElementSource::Vlm);
    assert_eq!(ocr_element_source(ExtractionMethod::Mixed, &vlm), ElementSource::Ocr);
    assert_eq!(
        ocr_element_source(ExtractionMethod::Ocr, &tesseract),
        ElementSource::Ocr
    );
}

#[test]
fn should_tag_the_elements_of_a_vlm_backend_document_as_vlm() {
    for (backend, expected) in [
        (crate::plugins::registry::VLM, ElementSource::Vlm),
        (crate::plugins::registry::TESSERACT, ElementSource::Ocr),
    ] {
        let selected = select_document(
            &mut state(ExtractionMethod::Ocr),
            "application/pdf",
            &config_with_backend(backend),
            &[],
        );

        let sources: Vec<_> = selected.doc.elements.iter().map(|element| element.source).collect();
        assert_eq!(sources, [Some(expected)], "{backend}");
    }
}

#[test]
fn should_replace_the_native_tables_only_of_pages_where_ocr_found_tables() {
    use crate::core::config::OutputFormat;

    let table = |page_number: u32, cell: &str| crate::types::Table {
        cells: vec![vec![cell.to_string()]],
        page_number,
        ..Default::default()
    };
    let table_element =
        |table_index: u32, page: u32| InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(page);
    for output_format in [OutputFormat::Markdown, OutputFormat::Plain] {
        let mut native = InternalDocument::new("pdf");
        for (index, page) in [(0, 1), (1, 2)] {
            native.push_table(table(page, &format!("native {page}")));
            native.push_element(table_element(index, page));
        }
        let mut read = InternalDocument::new("pdf");
        read.push_table(table(1, "ocr 1"));
        read.push_element(table_element(0, 1));
        let results = ahash::AHashMap::from([(1, "ocr 1".to_string()), (2, "page two read".to_string())]);
        let structured = ahash::AHashMap::from([(1, read)]);

        let (doc, _, _) = select_pdf_document(
            ExtractionMethod::Mixed,
            "ocr 1\n\npage two read",
            "application/pdf",
            Some(native),
            None,
            Some(&results),
            Some(&structured),
            None,
            &output_format,
        );

        let cells: Vec<&str> = doc.tables.iter().map(|table| table.cells[0][0].as_str()).collect();
        assert_eq!(cells, ["ocr 1", "native 2"], "{output_format:?}");
        let referenced: Vec<&str> = doc
            .elements
            .iter()
            .filter_map(|element| match element.kind {
                ElementKind::Table { table_index } => Some(cells[table_index as usize]),
                _ => None,
            })
            .collect();
        assert_eq!(referenced, ["ocr 1"], "{output_format:?}");
    }
}

/// Specks at the edge of a scan can read as a table; the native tables elsewhere on the page stay.
#[test]
fn a_read_table_replaces_only_the_native_tables_whose_place_it_covers() {
    let table = |cell: &str, y0: f64, y1: f64| crate::types::Table {
        cells: vec![vec![cell.to_string()]],
        page_number: 1,
        bounding_box: Some(ocr_box(y0, y1)),
        ..Default::default()
    };
    let tables_after = |read_table: crate::types::Table| {
        let mut native = InternalDocument::new("pdf");
        for (index, (cell, y0, y1)) in [("upper", 400.0, 700.0), ("lower", 50.0, 350.0)]
            .into_iter()
            .enumerate()
        {
            native.push_table(table(cell, y0, y1));
            let table_index = index as u32;
            native.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0));
        }
        let mut read = InternalDocument::new("pdf");
        read.push_table(read_table);
        read.push_element(InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0).with_page(1));
        let (doc, _, _) = select_pdf_document(
            ExtractionMethod::Mixed,
            "read",
            "application/pdf",
            Some(native),
            None,
            Some(&ahash::AHashMap::from([(1, "read".to_string())])),
            Some(&ahash::AHashMap::from([(1, read)])),
            None,
            &crate::core::config::OutputFormat::Markdown,
        );
        let cells: Vec<String> = doc.tables.iter().map(|table| table.cells[0][0].clone()).collect();
        let mut printed: Vec<String> = doc
            .elements
            .iter()
            .filter_map(|element| match element.kind {
                ElementKind::Table { table_index } => Some(cells[table_index as usize].clone()),
                _ => None,
            })
            .collect();
        printed.sort();
        (cells.join(" "), printed.join(" "))
    };
    let expected = |tables: &str, printed: &str| (tables.to_string(), printed.to_string());
    assert_eq!(
        tables_after(table("specks", 720.0, 725.0)),
        expected("upper lower specks", "lower specks upper")
    );
    assert_eq!(
        tables_after(table("ocr", 395.0, 690.0)),
        expected("lower ocr", "lower ocr")
    );
}

#[test]
fn should_tag_an_appended_form_field_paragraph_as_native() {
    let mut doc = InternalDocument::new("pdf");
    let field = crate::types::PdfFormField {
        name: "city".to_string(),
        full_name: "address.city".to_string(),
        field_type: crate::types::FormFieldType::Text,
        value: Some("Lisbon".to_string()),
        default_value: None,
        flags: 0,
        page: None,
        bbox: None,
        max_length: None,
        tooltip: None,
    };

    inject_unrepresented_form_field_elements(&mut doc, &[field], &Default::default());

    let added: Vec<_> = doc
        .elements
        .iter()
        .map(|element| (element.text.as_str(), element.source))
        .collect();
    assert_eq!(added, [("address.city: Lisbon", Some(ElementSource::Native))]);
}

#[test]
fn should_give_the_read_source_to_the_tables_of_ocr_pages_only() {
    let mut state = state(ExtractionMethod::Mixed);
    state.routing.structured_pages = Some(ahash::AHashMap::from([(2, InternalDocument::new("pdf"))]));

    let tables = ocr_tables(&state, &ExtractionConfig::default());

    assert_eq!(tables.source_of(1), ElementSource::Native);
    assert_eq!(tables.source_of(2), ElementSource::Ocr);
}

#[test]
fn should_give_the_read_source_to_every_table_of_a_whole_document_read() {
    let mut state = state(ExtractionMethod::Ocr);
    state.tables_from_ocr = true;

    let tables = ocr_tables(&state, &config_with_backend(crate::plugins::registry::VLM));

    assert_eq!(tables.source_of(1), ElementSource::Vlm);
    assert_eq!(tables.source_of(2), ElementSource::Vlm);
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[tokio::test]
async fn scanned_pdf_tables_have_stable_document_ids_after_reconciliation() {
    use crate::core::config::{OutputFormat, PageConfig};
    use crate::extractors::pdf::{NativeBlockingInput, extract_native_blocking, tests::two_page_native_text_pdf};
    use crate::types::Table;

    let first = Table {
        cells: vec![vec!["Item".into(), "Count".into()], vec!["Stand".into(), "4".into()]],
        page_number: 1,
        table_id: Some("table-1".into()),
        ..Default::default()
    };
    let second = Table {
        cells: vec![
            vec!["City".into(), "Year".into(), "Rate".into()],
            vec!["Cork".into(), "2025".into(), "30".into()],
        ],
        page_number: 2,
        table_id: Some("table-1".into()),
        ..Default::default()
    };
    let reconcile = |format, tables: Vec<Table>| async move {
        let config = ExtractionConfig {
            output_format: format,
            pages: Some(PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            use_cache: false,
            ..Default::default()
        };
        let native = extract_native_blocking(NativeBlockingInput {
            content: two_page_native_text_pdf().into(),
            config: config.clone(),
            #[cfg(feature = "layout-detection")]
            layout_images: None,
            #[cfg(feature = "layout-detection")]
            layout_results: None,
            #[cfg(feature = "layout-detection")]
            layout_hints: None,
            #[cfg(feature = "layout-detection")]
            layout_acceleration_override: None,
            #[cfg(feature = "layout-detection")]
            region_text_layout: None,
            preopened_native: None,
        })
        .expect("native frame of the synthetic two-page PDF");

        // Inject the same page-local identifiers OCR delivers, then let the production PDF
        // reconciler publish both the structured document and its per-page table copies.
        let mut read = InternalDocument::new("application/pdf");
        for (index, table) in tables.iter().enumerate() {
            read.push_table(table.clone());
            read.push_element(
                InternalElement::text(
                    ElementKind::Table {
                        table_index: index as u32,
                    },
                    "",
                    0,
                )
                .with_page(table.page_number),
            );
        }
        let page_texts = vec!["Inventory of stands".into(), "City rates for Cork".into()];
        let text = page_texts.join(
            "

",
        );
        let routing = OcrRoutingState {
            tables,
            internal_doc: Some(read),
            page_texts: Some(page_texts),
            ..Default::default()
        };
        build_document(
            &config,
            "application/pdf",
            native,
            state(ExtractionMethod::Ocr).layout,
            routing,
            text,
            ExtractionMethod::Ocr,
        )
        .await
        .expect("reconcile the whole-document OCR result")
    };
    let signature = |table: &Table| (table.page_number, table.table_id.clone(), table.cells.clone());
    let published = |doc: &InternalDocument| doc.tables.iter().map(signature).collect::<Vec<_>>();
    let on_pages = |doc: &InternalDocument| {
        let pages = doc.prebuilt_pages.as_ref().expect("two output pages were requested");
        assert_eq!(pages.len(), 2);
        pages
            .iter()
            .flat_map(|page| page.tables.iter().map(|table| signature(table)))
            .collect::<Vec<_>>()
    };

    let single = reconcile(OutputFormat::Markdown, vec![first.clone()]).await;
    let repeated = reconcile(OutputFormat::Markdown, vec![first.clone()]).await;
    assert_eq!(published(&single), [signature(&first)]);
    assert_eq!(published(&repeated), published(&single));
    assert_eq!(on_pages(&repeated), on_pages(&single));

    let mut expected_second = second.clone();
    expected_second.table_id = Some("table-2".into());
    let expected = [signature(&first), signature(&expected_second)];
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let result = reconcile(format.clone(), vec![first.clone(), second.clone()]).await;
        assert_eq!(
            (published(&result), on_pages(&result)),
            (expected.to_vec(), expected.to_vec()),
            "{format:?}"
        );
    }
}

#[test]
fn mixed_ocr_tables_share_ids_across_projections_without_renaming_native_continuations() {
    use crate::types::{BoundingBox, Table};

    let table = |page_number, cell: &str, id: &str, y0, y1| Table {
        cells: vec![vec![cell.into()]],
        page_number,
        table_id: Some(id.into()),
        bounding_box: Some(BoundingBox {
            x0: 0.0,
            y0,
            x1: 50.0,
            y1,
        }),
        ..Default::default()
    };
    let first = table(1, "Repeated scan", "table-1", 10.0, 20.0);
    let second = table(2, "Repeated scan", "table-1", 10.0, 20.0);
    let head = table(2, "Native head", "table-2", 40.0, 50.0);
    let tail = table(3, "Native tail", "table-2", 40.0, 50.0);
    let superseded = table(1, "Native shadow", "table-1", 10.0, 20.0);
    let represented = |tables: &[Table]| {
        let mut doc = InternalDocument::new("application/pdf");
        for table in tables {
            let table_index = doc.push_table(table.clone());
            doc.push_element(
                InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(table.page_number),
            );
        }
        doc
    };

    let mut state = state(ExtractionMethod::Mixed);
    state.tables = vec![superseded, head.clone(), tail.clone()];
    state.native_document = Some(represented(&state.tables));
    let texts = vec!["First scan".into(), "Second scan".into(), "Native tail".into()];
    state.page_contents = Some(native_finalize::page_contents_from_texts(&texts));
    state.routing.results_map = Some(ahash::AHashMap::from([(1, texts[0].clone()), (2, texts[1].clone())]));
    state.routing.structured_pages = Some(ahash::AHashMap::from([
        (2, represented(std::slice::from_ref(&second))),
        (1, represented(std::slice::from_ref(&first))),
    ]));

    let pages = assign_page_tables(&mut state).expect("all three pages were requested");
    let selection = select_document(&mut state, "application/pdf", &ExtractionConfig::default(), &[]);
    let mut numbered = second;
    numbered.table_id = Some("table-3".into());
    let expected = vec![first, head, numbered, tail];
    let actual = pages
        .iter()
        .flat_map(|page| page.tables.iter().map(|table| table.as_ref()))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
    assert_eq!(selection.doc.tables, expected);

    let owned_tables = selection.doc.elements.iter().filter_map(|element| match element.kind {
        ElementKind::Table { table_index } => selection.doc.tables.get(table_index as usize),
        _ => None,
    });
    let ocr_ids = owned_tables
        .filter(|table| table.cells[0][0] == "Repeated scan")
        .map(|table| table.table_id.as_deref())
        .collect::<Vec<_>>();
    assert_eq!(ocr_ids, [Some("table-1"), Some("table-3")]);
}

#[test]
fn whole_document_ocr_table_ids_reserve_native_continuations_and_follow_reading_order() {
    use crate::types::Table;

    let table = |page_number, cell: &str, id: Option<&str>| Table {
        cells: vec![vec![cell.into()]],
        page_number,
        table_id: id.map(str::to_owned),
        ..Default::default()
    };
    let mut native = vec![
        table(3, "Native head", Some("table-2")),
        table(4, "Native tail", Some("table-2")),
    ];
    let first = table(1, "First page grid", Some("table-1"));
    let upper = table(2, "Upper grid", Some("table-2"));
    let lower = table(2, "Lower grid", Some("table-1"));
    let unidentified = table(1, "Unidentified grid", None);
    let mut lower_document = lower.clone();
    lower_document.table_id = None;
    let mut upper_read = upper.clone();
    upper_read.table_id = None;
    let unmatched = table(1, "Unidentified page-only grid", None);
    let mut document = vec![unidentified.clone(), first.clone(), upper, lower_document];
    let mut read = vec![first, unidentified, unmatched, lower, upper_read];

    number_whole_document_ocr_tables(&native, &mut read, &mut document);
    replace_tables_with_ocr_output(&mut native, read);

    let ids = |tables: &[Table]| tables.iter().map(|table| table.table_id.clone()).collect::<Vec<_>>();
    let expected = |ids: &[Option<&str>]| ids.iter().map(|id| id.map(str::to_owned)).collect::<Vec<_>>();
    assert_eq!(
        ids(&document),
        expected(&[None, Some("table-1"), Some("table-3"), Some("table-4")])
    );
    assert_eq!(
        ids(&native),
        expected(&[
            Some("table-1"),
            None,
            None,
            Some("table-4"),
            Some("table-3"),
            Some("table-2"),
            Some("table-2")
        ])
    );
}

/// Native text without a page holds a native table's words, not an OCR table's.
#[test]
fn should_match_each_table_against_the_text_of_its_own_read() {
    for (every_table, added) in [(true, 1), (false, 0)] {
        let mut doc = InternalDocument::new("pdf");
        let mut paragraph = InternalElement::text(ElementKind::Paragraph, WORDS, 0);
        paragraph.source = Some(ElementSource::Native);
        doc.push_element(paragraph);
        let mut selected = SelectedDocument {
            doc,
            is_structured: false,
            origin: PdfDocumentOrigin::Ocr,
            backend_metadata: Default::default(),
        };
        let table = crate::types::Table {
            cells: vec![WORDS.split(' ').map(str::to_string).collect()],
            page_number: 1,
            ..Default::default()
        };

        attach_unrepresented_content(
            &mut selected,
            vec![table],
            Vec::new(),
            &Default::default(),
            &ExtractionConfig::default(),
            &OcrTables {
                every_table,
                pages: Default::default(),
                source: ElementSource::Ocr,
            },
            &OcrRoutingState::default(),
            &Default::default(),
        );

        let table_elements = selected
            .doc
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Table { .. }))
            .count();
        assert_eq!(table_elements, added, "every_table: {every_table}");
    }
}

#[test]
fn should_print_the_native_table_of_the_one_page_of_a_mixed_document_that_ocr_read() {
    use crate::core::config::OutputFormat;

    for output_format in [OutputFormat::Markdown, OutputFormat::Plain] {
        let mut doc = InternalDocument::new("pdf");
        for (page, text) in [(1, "native words"), (2, WORDS)] {
            doc.push_element(InternalElement::text(ElementKind::Paragraph, text, 0).with_page(page));
        }
        doc.elements[0].source = Some(ElementSource::Native);
        doc.elements[1].source = Some(ElementSource::Ocr);
        doc.push_table(crate::types::Table {
            cells: vec![WORDS.split(' ').map(str::to_string).collect()],
            page_number: 2,
            ..Default::default()
        });
        let mut selected = SelectedDocument {
            doc,
            is_structured: true,
            origin: PdfDocumentOrigin::Mixed,
            backend_metadata: Default::default(),
        };
        let routing = OcrRoutingState {
            results_map: Some(ahash::AHashMap::from([(2, WORDS.to_string())])),
            ..Default::default()
        };

        attach_unrepresented_content(
            &mut selected,
            Vec::new(),
            Vec::new(),
            &Default::default(),
            &ExtractionConfig {
                output_format: output_format.clone(),
                ..Default::default()
            },
            &OcrTables {
                every_table: false,
                pages: Default::default(),
                source: ElementSource::Ocr,
            },
            &routing,
            &Default::default(),
        );

        let printed: Vec<_> = selected
            .doc
            .elements
            .iter()
            .map(|element| (element.kind, element.text.as_str(), element.page))
            .collect();
        assert_eq!(
            printed,
            [
                (ElementKind::Paragraph, "native words", Some(1)),
                (ElementKind::Table { table_index: 0 }, "", Some(2)),
            ],
            "{output_format:?}"
        );
    }
}

#[test]
fn should_not_inject_the_native_table_of_a_rejected_text_layer() {
    let mut doc = InternalDocument::new("pdf");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "read text", 0).with_page(2));
    doc.push_table(crate::types::Table {
        cells: vec![WORDS.split(' ').map(str::to_string).collect()],
        page_number: 2,
        ..Default::default()
    });
    let mut selected = SelectedDocument {
        doc,
        is_structured: false,
        origin: PdfDocumentOrigin::Ocr,
        backend_metadata: Default::default(),
    };

    attach_unrepresented_content(
        &mut selected,
        Vec::new(),
        Vec::new(),
        &Default::default(),
        &ExtractionConfig::default(),
        &OcrTables {
            every_table: false,
            pages: Default::default(),
            source: ElementSource::Ocr,
        },
        &OcrRoutingState::default(),
        &ahash::AHashSet::from([2]),
    );

    assert!(
        selected
            .doc
            .elements
            .iter()
            .all(|element| !matches!(element.kind, ElementKind::Table { .. }))
    );
}

#[test]
fn should_not_print_the_native_table_of_a_page_whose_text_layer_was_rejected() {
    let mut doc = InternalDocument::new("pdf");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "native words", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "read words", 0).with_page(2));
    doc.elements[0].source = Some(ElementSource::Native);
    doc.elements[1].source = Some(ElementSource::Ocr);
    doc.push_table(crate::types::Table {
        cells: vec![WORDS.split(' ').map(str::to_string).collect()],
        page_number: 2,
        ..Default::default()
    });
    let mut selected = SelectedDocument {
        doc,
        is_structured: true,
        origin: PdfDocumentOrigin::Mixed,
        backend_metadata: Default::default(),
    };
    let routing = OcrRoutingState {
        results_map: Some(ahash::AHashMap::from([(2, "read words".to_string())])),
        ..Default::default()
    };

    attach_unrepresented_content(
        &mut selected,
        Vec::new(),
        Vec::new(),
        &Default::default(),
        &ExtractionConfig::default(),
        &OcrTables {
            every_table: false,
            pages: Default::default(),
            source: ElementSource::Ocr,
        },
        &routing,
        &ahash::AHashSet::from([2]),
    );

    assert!(
        selected
            .doc
            .elements
            .iter()
            .all(|element| !matches!(element.kind, ElementKind::Table { .. }))
    );
}

#[test]
fn should_print_the_native_table_of_a_rejected_text_layer_that_ocr_corroborates() {
    let mut doc = InternalDocument::new("pdf");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "native words", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, WORDS, 0).with_page(2));
    doc.elements[0].source = Some(ElementSource::Native);
    doc.elements[1].source = Some(ElementSource::Ocr);
    doc.push_table(crate::types::Table {
        cells: vec![WORDS.split(' ').map(str::to_string).collect()],
        page_number: 2,
        ..Default::default()
    });
    let mut selected = SelectedDocument {
        doc,
        is_structured: true,
        origin: PdfDocumentOrigin::Mixed,
        backend_metadata: Default::default(),
    };
    let routing = OcrRoutingState {
        results_map: Some(ahash::AHashMap::from([(2, WORDS.to_string())])),
        ..Default::default()
    };

    attach_unrepresented_content(
        &mut selected,
        Vec::new(),
        Vec::new(),
        &Default::default(),
        &ExtractionConfig::default(),
        &OcrTables {
            every_table: false,
            pages: Default::default(),
            source: ElementSource::Ocr,
        },
        &routing,
        &ahash::AHashSet::from([2]),
    );

    assert_eq!(
        sourced_text(&selected.doc),
        [("native words", Some(ElementSource::Native))],
        "the corroborated table element replaces the read paragraph"
    );
    assert!(
        selected
            .doc
            .elements
            .iter()
            .any(|element| matches!(element.kind, ElementKind::Table { table_index: 0 })),
        "the corroborated table keeps its structure"
    );
}

/// The text is printed in place of a structure that lacks it, so a table of a typed page prints when the text
/// lacks its cells.
#[test]
fn should_print_a_table_that_the_text_in_place_of_the_structure_lacks() {
    let mut state = state(ExtractionMethod::Mixed);
    state.text = "typed words\n\nread words".to_string();
    state.selector_boundaries = Some(vec![
        crate::types::PageBoundary {
            byte_start: 0,
            byte_end: 11,
            page_number: 1,
        },
        crate::types::PageBoundary {
            byte_start: 13,
            byte_end: 23,
            page_number: 2,
        },
    ]);
    state.native_document = Some(native_first_page());
    state.routing.results_map = Some(ahash::AHashMap::from([(2, "read words".to_string())]));
    state.routing.structure_omits_native_text = true;
    let config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Markdown,
        ..Default::default()
    };
    let mut selected = select_document(&mut state, "application/pdf", &config, &[]);
    assert_eq!(
        sourced_text(&selected.doc),
        [
            ("typed words", Some(ElementSource::Native)),
            ("read words", Some(ElementSource::Ocr)),
        ]
    );

    attach_unrepresented_content(
        &mut selected,
        vec![crate::types::Table {
            cells: vec![WORDS.split(' ').map(str::to_string).collect()],
            page_number: 1,
            ..Default::default()
        }],
        Vec::new(),
        &Default::default(),
        &config,
        &OcrTables {
            every_table: false,
            pages: Default::default(),
            source: ElementSource::Ocr,
        },
        &state.routing,
        &Default::default(),
    );

    let printed: Vec<_> = selected
        .doc
        .elements
        .iter()
        .filter(|element| matches!(element.kind, ElementKind::Table { .. }))
        .map(|element| element.kind)
        .collect();
    assert_eq!(printed, [ElementKind::Table { table_index: 0 }]);
}

/// The sources of the elements that hold text, with the text.
fn sourced_text(doc: &InternalDocument) -> Vec<(&str, Option<ElementSource>)> {
    doc.elements
        .iter()
        .filter(|element| !element.text.is_empty())
        .map(|element| (element.text.as_str(), element.source))
        .collect()
}

fn native_first_page() -> InternalDocument {
    let mut native = InternalDocument::new("pdf");
    native.push_element(InternalElement::text(ElementKind::Paragraph, "native words", 0).with_page(1));
    native
}

#[test]
fn should_tag_the_merged_pages_of_a_mixed_document_as_ocr() {
    let results = ahash::AHashMap::from([(2, "read words".to_string())]);

    let (doc, _, _) = select_pdf_document(
        ExtractionMethod::Mixed,
        "native words\n\nread words",
        "application/pdf",
        Some(native_first_page()),
        None,
        Some(&results),
        None,
        None,
        &crate::core::config::OutputFormat::Plain,
    );

    assert_eq!(
        sourced_text(&doc),
        [
            ("native words", Some(ElementSource::Native)),
            ("read words", Some(ElementSource::Ocr)),
        ]
    );
}

#[cfg(ocr_native)]
#[test]
fn should_tag_the_text_of_a_picture_raster_as_ocr_in_a_native_document() {
    let mut state = state(ExtractionMethod::Native);
    state.text = "native words".to_string();
    state.native_document = Some(native_first_page());
    state.routing.results_map = Some(ahash::AHashMap::from([(2, "picture words".to_string())]));
    state.routing.picture_pages =
        ahash::AHashMap::from([(2, picture_layer::RetainedPicturePage::visible_only("label"))]);

    let selected = select_document(&mut state, "application/pdf", &ExtractionConfig::default(), &[]);

    assert_eq!(
        sourced_text(&selected.doc),
        [
            ("native words", Some(ElementSource::Native)),
            ("picture words", Some(ElementSource::Ocr)),
        ]
    );
}

#[test]
fn should_tag_an_appended_annotation_paragraph_as_native() {
    let mut state = state(ExtractionMethod::Native);
    state.text = "native words".to_string();
    state.native_document = Some(native_first_page());
    state.annotation_text_fallback = Some(extraction::AnnotationTextFallback::from_annotation_pages(vec![vec![
        "margin note".to_string(),
    ]]));

    let selected = select_document(&mut state, "application/pdf", &ExtractionConfig::default(), &[]);

    assert_eq!(
        sourced_text(&selected.doc),
        [
            ("native words", Some(ElementSource::Native)),
            ("margin note", Some(ElementSource::Native)),
        ]
    );
}

/// One page whose MediaBox starts at `(0, origin_y)`, read by OCR: the text box is measured from the
/// box's corner and the table box is in user space already.
fn read_page_boxes(origin_y: f32) -> InternalDocument {
    let frame = crate::types::PdfPageCoordinateFrame::from_media_box(1, 0.0, origin_y, 612.0, origin_y + 792.0, 0)
        .expect("a usable MediaBox");
    let table_box = ocr_box(f64::from(origin_y) + 200.0, f64::from(origin_y) + 300.0);
    let mut read = InternalDocument::new("pdf");
    let mut paragraph = InternalElement::text(ElementKind::Paragraph, WORDS, 0).with_page(1);
    paragraph.bbox = Some(ocr_box(680.0, 700.0));
    read.push_element(paragraph);
    read.push_table(crate::types::Table {
        cells: vec![vec!["cell".to_string()]],
        page_number: 1,
        bounding_box: Some(table_box),
        ..Default::default()
    });
    let mut table = InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0).with_page(1);
    table.bbox = Some(table_box);
    read.push_element(table);
    let mut state = state(ExtractionMethod::Ocr);
    state.routing.internal_doc = Some(read);

    select_document(&mut state, "application/pdf", &ExtractionConfig::default(), &[frame]).doc
}

fn ocr_box(y0: f64, y1: f64) -> crate::types::BoundingBox {
    crate::types::BoundingBox {
        x0: 10.0,
        y0,
        x1: 300.0,
        y1,
    }
}

#[test]
fn should_publish_ocr_element_boxes_in_pdf_user_space() {
    for (origin_y, text_box, table_box) in [
        (0.0, ocr_box(680.0, 700.0), ocr_box(200.0, 300.0)),
        (100.0, ocr_box(780.0, 800.0), ocr_box(300.0, 400.0)),
    ] {
        let doc = read_page_boxes(origin_y);

        let boxes: Vec<_> = doc.elements.iter().map(|element| element.bbox).collect();
        assert_eq!(boxes, [Some(text_box), Some(table_box)], "origin {origin_y}");
    }
}

#[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
#[test]
fn should_replace_ocr_text_with_the_region_answer_on_a_page_with_an_offset_media_box() {
    use crate::extractors::pdf::region_vlm::{RegionVlmResult, inject_region_results};

    let answer = WORDS.to_uppercase();
    for origin_y in [0.0, 100.0] {
        let mut doc = read_page_boxes(origin_y);
        let hint = crate::pdf::structure::types::LayoutHint {
            class_name: crate::pdf::structure::types::LayoutHintClass::Other,
            confidence: 0.9,
            left: 0.0,
            bottom: origin_y + 670.0,
            right: 612.0,
            top: origin_y + 710.0,
        };

        inject_region_results(
            &mut doc,
            vec![RegionVlmResult {
                page_index: 0,
                markdown: answer.clone(),
                hint,
            }],
            None,
        );

        let texts: Vec<_> = doc
            .elements
            .iter()
            .filter(|element| element.kind == ElementKind::Paragraph)
            .map(|element| element.text.as_str())
            .collect();
        assert_eq!(texts, [answer.as_str()], "origin {origin_y}");
    }
}
