use super::*;

mod captions;
/// What `html_options` change in a chapter.
mod options;

fn epub_with_inline_image() -> Vec<u8> {
    epub_with_image(b"\x89PNG")
}

fn epub_with_image(image: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut archive = zip::ZipWriter::new(Cursor::new(&mut bytes));
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        archive.start_file("mimetype", stored).unwrap();
        std::io::Write::write_all(&mut archive, b"application/epub+zip").unwrap();
        for (path, content) in [
            (
                "META-INF/container.xml",
                br#"<?xml version="1.0"?><container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#.as_slice(),
            ),
            (
                "OEBPS/content.opf",
                br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier>id</dc:identifier><dc:title>Stock</dc:title><dc:language>en</dc:language></metadata><manifest><item id="c1" href="chapter.xhtml" media-type="application/xhtml+xml"/><item id="p1" href="label.png" media-type="image/png"/></manifest><spine><itemref idref="c1"/></spine></package>"#.as_slice(),
            ),
            (
                "OEBPS/chapter.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Stock list</p><img src="label.png"/></body></html>"#.as_slice(),
            ),
        ] {
            archive.start_file(path, zip::write::SimpleFileOptions::default()).unwrap();
            std::io::Write::write_all(&mut archive, content).unwrap();
        }
        archive
            .start_file("OEBPS/label.png", zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut archive, image).unwrap();
        archive.finish().unwrap();
    }
    bytes
}

#[test]
fn test_epub_extractor_plugin_interface() {
    let extractor = EpubExtractor::new();
    assert_eq!(extractor.name(), "epub-extractor");
    assert_eq!(extractor.version(), env!("CARGO_PKG_VERSION"));
    assert_eq!(extractor.priority(), 60);
    assert!(!extractor.supported_mime_types().is_empty());
}

#[test]
fn test_epub_extractor_default() {
    let extractor = EpubExtractor;
    assert_eq!(extractor.name(), "epub-extractor");
}

#[tokio::test]
async fn test_epub_extractor_initialize_shutdown() {
    let extractor = EpubExtractor::new();
    assert!(extractor.initialize().is_ok());
    assert!(extractor.shutdown().is_ok());
}

#[tokio::test]
async fn should_not_cache_markdown_before_spine_image_ocr_runs() {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ocr: Some(crate::core::config::OcrConfig::default()),
        ..Default::default()
    };

    let doc = EpubExtractor::new()
        .extract_content(&epub_with_inline_image(), "application/epub+zip", &config)
        .await
        .expect("EPUB extraction must succeed");

    assert!(doc.supplied_content.is_none());
    assert_eq!(doc.images.len(), 1);
}

#[tokio::test]
async fn should_not_read_image_bytes_nobody_asked_for() {
    let extract = |config: ExtractionConfig| async move {
        EpubExtractor::new()
            .extract_content(&epub_with_inline_image(), "application/epub+zip", &config)
            .await
            .expect("EPUB extraction must succeed")
    };

    let unasked = extract(ExtractionConfig::default()).await;
    assert_eq!(unasked.images.len(), 1, "the image is still recorded");
    assert!(
        unasked.images[0].data.is_empty(),
        "its member is not inflated into memory"
    );

    let asked = extract(ExtractionConfig {
        images: Some(crate::core::config::ImageExtractionConfig {
            extract_images: true,
            ..Default::default()
        }),
        ..Default::default()
    })
    .await;
    assert_eq!(&asked.images[0].data[..], b"\x89PNG");
}

#[test]
fn test_epub_extractor_supported_mime_types() {
    let extractor = EpubExtractor::new();
    assert_eq!(extractor.supported_mime_types(), &["application/epub+zip"]);
}

#[test]
fn should_detect_cover_asset_already_rendered_by_spine() {
    let documents = vec![content::EpubSpineDocument {
        objects_only: false,
        file_path: "OEBPS/text/cover.xhtml".to_string(),
        xhtml: r#"<html><body><img src="../images/cover.jpg" alt="Cover"/></body></html>"#.to_string(),
    }];

    assert!(EpubExtractor::spine_references_asset(
        &documents,
        "OEBPS/images/cover.jpg"
    ));
    assert!(!EpubExtractor::spine_references_asset(
        &documents,
        "OEBPS/images/other.jpg"
    ));
}

#[test]
fn test_epub_full_dublin_core_metadata() {
    let opf = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Test Book</dc:title>
    <dc:creator>Test Author</dc:creator>
    <dc:language>en</dc:language>
    <dc:coverage>Worldwide</dc:coverage>
    <dc:format>application/epub+zip</dc:format>
    <dc:relation>http://example.com/related</dc:relation>
    <dc:source>Original Manuscript</dc:source>
    <dc:type>Text</dc:type>
    <dc:publisher>Test Publisher</dc:publisher>
    <dc:description>A test book</dc:description>
    <dc:rights>CC BY 4.0</dc:rights>
    <meta name="cover" content="cover-img"/>
  </metadata>
  <manifest>
    <item id="cover-img" href="images/cover.jpg" media-type="image/jpeg"/>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="ch1"/>
  </spine>
</package>"#;

    let mut budget = crate::security::SecurityBudget::with_defaults();
    let (package, _warnings) = metadata::parse_opf(opf, "", &mut budget, SecurityLimits::default().max_iterations)
        .expect("Metadata parse failed");
    let epub_meta = &package.metadata;
    assert_eq!(epub_meta.title, Some("Test Book".to_string()));
    assert_eq!(epub_meta.coverage, Some("Worldwide".to_string()));
    assert_eq!(epub_meta.format, Some("application/epub+zip".to_string()));
    assert_eq!(epub_meta.relation, Some("http://example.com/related".to_string()));
    assert_eq!(epub_meta.source, Some("Original Manuscript".to_string()));
    assert_eq!(epub_meta.dc_type, Some("Text".to_string()));
    assert_eq!(epub_meta.cover_image_href, Some("images/cover.jpg".to_string()));

    let format_meta = FormatMetadata::Epub(EpubMetadata {
        coverage: epub_meta.coverage.clone(),
        dc_format: epub_meta.format.clone(),
        relation: epub_meta.relation.clone(),
        source: epub_meta.source.clone(),
        dc_type: epub_meta.dc_type.clone(),
        cover_image: epub_meta.cover_image_href.clone(),
    });
    match &format_meta {
        FormatMetadata::Epub(em) => {
            assert_eq!(em.coverage.as_deref(), Some("Worldwide"));
            assert_eq!(em.dc_format.as_deref(), Some("application/epub+zip"));
            assert_eq!(em.relation.as_deref(), Some("http://example.com/related"));
            assert_eq!(em.source.as_deref(), Some("Original Manuscript"));
            assert_eq!(em.dc_type.as_deref(), Some("Text"));
            assert_eq!(em.cover_image.as_deref(), Some("images/cover.jpg"));
        }
        _ => panic!("Expected FormatMetadata::Epub variant"),
    }

    let additional = metadata::build_additional_metadata(epub_meta);
    assert!(additional.contains_key("publisher"));
    assert!(additional.contains_key("description"));
    assert!(additional.contains_key("rights"));
    assert!(!additional.contains_key("coverage"));
    assert!(!additional.contains_key("format"));
    assert!(!additional.contains_key("relation"));
    assert!(!additional.contains_key("source"));
    assert!(!additional.contains_key("type"));
    assert!(!additional.contains_key("cover_image"));
}

fn epub_with_members(manifest: &str, spine: &str, members: &[(&str, &str)]) -> Vec<u8> {
    let opf = format!(
        r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier>id</dc:identifier><dc:title>Cap</dc:title><dc:language>en</dc:language></metadata><manifest>{manifest}</manifest><spine>{spine}</spine></package>"#
    );
    let mut bytes = Vec::new();
    {
        let mut archive = zip::ZipWriter::new(Cursor::new(&mut bytes));
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        archive.start_file("mimetype", stored).unwrap();
        std::io::Write::write_all(&mut archive, b"application/epub+zip").unwrap();
        let container = r#"<?xml version="1.0"?><container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;
        for (path, content) in [
            ("META-INF/container.xml", container),
            ("OEBPS/content.opf", opf.as_str()),
        ]
        .into_iter()
        .chain(members.iter().copied())
        {
            archive
                .start_file(path, zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut archive, content.as_bytes()).unwrap();
        }
        archive.finish().unwrap();
    }
    bytes
}

#[tokio::test]
async fn legacy_spine_media_type_renders_the_complete_xhtml_chapter() {
    let epub = epub_with_members(
        r#"<item id="c1" href="c1.htm" media-type="text/x-oeb1-document"/>"#,
        r#"<itemref idref="c1"/>"#,
        &[(
            "OEBPS/c1.htm",
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>The whole book is in here.</p></body></html>"#,
        )],
    );
    let input = crate::ExtractInput::from_bytes(epub, "application/epub+zip", None);
    let result = crate::extract(input, &uncached(OutputFormat::Plain)).await.unwrap();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let [document] = result.results.as_slice() else {
        panic!("expected one EPUB document");
    };
    assert_eq!(document.content.trim(), "The whole book is in here.");
    assert!(
        document.processing_warnings.is_empty(),
        "{:?}",
        document.processing_warnings
    );
}

#[tokio::test]
async fn unsupported_spine_media_type_still_uses_the_manifest_fallback() {
    let epub = epub_with_members(
        r#"<item id="c1" href="opaque.xhtml" media-type="application/octet-stream" fallback="body"/>
           <item id="body" href="fallback.xhtml" media-type="application/xhtml+xml"/>"#,
        r#"<itemref idref="c1"/>"#,
        &[
            (
                "OEBPS/opaque.xhtml",
                "<html><body><p>Unsupported item</p></body></html>",
            ),
            (
                "OEBPS/fallback.xhtml",
                "<html><body><p>Fallback chapter</p></body></html>",
            ),
        ],
    );
    let input = crate::ExtractInput::from_bytes(epub, "application/epub+zip", None);
    let result = crate::extract(input, &uncached(OutputFormat::Plain)).await.unwrap();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let [document] = result.results.as_slice() else {
        panic!("expected one EPUB document");
    };
    assert_eq!(document.content.trim(), "Fallback chapter");
}

fn epub_with_two_chapters() -> Vec<u8> {
    epub_with_members(
        r#"<item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="two.xhtml" media-type="application/xhtml+xml"/>"#,
        r#"<itemref idref="c1"/><itemref idref="c2"/>"#,
        &[
            (
                "OEBPS/one.xhtml",
                r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>First</p></body></html>"#,
            ),
            (
                "OEBPS/two.xhtml",
                r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Second</p></body></html>"#,
            ),
        ],
    )
}

fn config_with_html_element_cap(max_html_elements: usize) -> ExtractionConfig {
    ExtractionConfig {
        security_limits: Some(crate::security::SecurityLimits {
            max_html_elements,
            ..Default::default()
        }),
        ..ExtractionConfig::default()
    }
}

#[tokio::test]
async fn html_element_cap_is_shared_across_the_spine() {
    let epub = epub_with_two_chapters();
    let within = EpubExtractor::new()
        .extract_content(&epub, "application/epub+zip", &config_with_html_element_cap(12))
        .await
        .expect("two six-tag chapters fit a twelve-tag cap");
    assert!(!within.elements.is_empty());

    let error = EpubExtractor::new()
        .extract_content(&epub, "application/epub+zip", &config_with_html_element_cap(10))
        .await
        .expect_err("each chapter fits a ten-tag cap but the spine does not");
    let crate::XbergError::Security { source, .. } = &error else {
        panic!("expected a security error, got {error:?}");
    };
    assert!(
        matches!(
            source
                .as_deref()
                .and_then(|s| s.downcast_ref::<crate::security::SecurityError>()),
            Some(crate::security::SecurityError::TooManyHtmlElements { count: 12, max: 10 })
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn html_element_cap_charges_a_navigation_document_that_is_not_extracted() {
    let items: String = (0..20)
        .map(|i| format!(r#"<li><a href="one.xhtml">Part {i}</a></li>"#))
        .collect();
    let nav = format!(
        r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="toc"><h1>Contents</h1><ol>{items}</ol></nav></body></html>"#
    );
    let epub = epub_with_members(
        r#"<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/>"#,
        r#"<itemref idref="nav"/><itemref idref="c1"/>"#,
        &[
            ("OEBPS/nav.xhtml", nav.as_str()),
            (
                "OEBPS/one.xhtml",
                r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>First</p></body></html>"#,
            ),
        ],
    );

    let error = EpubExtractor::new()
        .extract_content(&epub, "application/epub+zip", &config_with_html_element_cap(50))
        .await
        .expect_err("the navigation document alone exceeds a fifty-tag cap");
    let crate::XbergError::Security { source, .. } = &error else {
        panic!("expected a security error, got {error:?}");
    };
    assert!(
        matches!(
            source
                .as_deref()
                .and_then(|s| s.downcast_ref::<crate::security::SecurityError>()),
            Some(crate::security::SecurityError::TooManyHtmlElements { max: 50, .. })
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn should_report_header_rows_and_carry_the_same_text_in_content_and_elements() {
    let chapter = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Stock list</p><table><tr><th>Name</th></tr><tr><td>Bolt</td></tr></table><table><tr><td>Nut</td></tr></table></body></html>"#;
    let epub = epub_with_members(
        r#"<item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/>"#,
        r#"<itemref idref="c1"/>"#,
        &[("OEBPS/one.xhtml", chapter)],
    );
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ..ExtractionConfig::default()
    };

    let document = EpubExtractor::new()
        .extract_content(&epub, "application/epub+zip", &config)
        .await
        .expect("EPUB extraction must succeed");

    let headers: Vec<bool> = document.tables.iter().map(|table| table.has_header).collect();
    assert_eq!(headers, [true, false]);

    let rendered = crate::rendering::render_markdown(&document);
    for word in ["Stock list", "Name", "Bolt", "Nut"] {
        assert_eq!(rendered.matches(word).count(), 1, "{word} in {rendered:?}");
        let in_elements = document.elements.iter().filter(|e| e.text.contains(word)).count();
        let in_tables = document
            .tables
            .iter()
            .flat_map(|table| table.cells.iter().flatten())
            .filter(|cell| cell.contains(word))
            .count();
        assert_eq!(in_elements.max(in_tables), 1, "{word}");
    }
}

#[tokio::test]
async fn should_keep_the_content_of_a_quote_under_a_heading_inside_the_quote() {
    use crate::types::internal::ElementKind;

    let epub = epub_with_members(
        r#"<item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/>"#,
        r#"<itemref idref="c1"/>"#,
        &[(
            "OEBPS/one.xhtml",
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>Title</h1><blockquote><p>quoted one</p><p>quoted two</p></blockquote><p>after</p></body></html>"#,
        )],
    );

    let document = EpubExtractor::new()
        .extract_content(&epub, "application/epub+zip", &ExtractionConfig::default())
        .await
        .expect("EPUB extraction must succeed");

    let elements: Vec<(ElementKind, &str)> = document.elements.iter().map(|e| (e.kind, e.text.as_str())).collect();
    assert_eq!(
        elements,
        [
            (ElementKind::Heading { level: 1 }, "Title"),
            (ElementKind::QuoteStart, ""),
            (ElementKind::Paragraph, "quoted one"),
            (ElementKind::Paragraph, "quoted two"),
            (ElementKind::QuoteEnd, ""),
            (ElementKind::Paragraph, "after"),
        ]
    );
}

async fn extract_chapter(body: &str, config: &ExtractionConfig) -> InternalDocument {
    let chapter = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{body}</body></html>"#);
    let epub = epub_with_members(
        r#"<item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/>"#,
        r#"<itemref idref="c1"/>"#,
        &[("OEBPS/one.xhtml", chapter.as_str())],
    );
    EpubExtractor::new()
        .extract_content(&epub, "application/epub+zip", config)
        .await
        .expect("EPUB extraction must succeed")
}

#[tokio::test]
async fn should_keep_table_cells_under_their_columns_across_spans() {
    let document = extract_chapter(
        r#"<table><tr><th colspan="2">When</th><th>Qty</th></tr><tr><td rowspan="2">Q1</td><td>Jan</td><td>10</td></tr><tr><td>Feb</td><td>20</td></tr></table>"#,
        &ExtractionConfig::default(),
    )
    .await;

    assert_eq!(
        document.tables[0].cells,
        [["When", "", "Qty"], ["Q1", "Jan", "10"], ["", "Feb", "20"]]
    );
}

#[tokio::test]
async fn should_keep_every_table_past_the_cell_limit_and_warn_once() {
    let table = "<table><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table>";
    let config = ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_table_cells: 6,
            ..Default::default()
        }),
        ..Default::default()
    };

    let document = extract_chapter(&table.repeat(3), &config).await;

    assert_eq!(document.tables.len(), 3);
    for extracted in &document.tables {
        assert_eq!(extracted.cells, [["a", "b"], ["c", "d"]]);
    }
    let warnings = document
        .processing_warnings
        .iter()
        .filter(|warning| warning.message.contains("not placed under their columns"))
        .count();
    assert_eq!(warnings, 1, "{:?}", document.processing_warnings);
}

#[tokio::test]
async fn should_not_let_column_padding_take_a_book_past_the_cell_limit() {
    let spanned = r#"<table><tr><td colspan="3">a</td></tr><tr><td>b</td></tr></table>"#;
    let plain = "<table><tr><td>c</td><td>d</td></tr></table>";
    let limits = SecurityLimits {
        max_table_cells: 6,
        ..Default::default()
    };
    let config = ExtractionConfig {
        security_limits: Some(limits.clone()),
        ..Default::default()
    };

    let document = extract_chapter(&format!("{spanned}{plain}"), &config).await;

    assert_eq!(document.tables[0].cells, [["a"], ["b"]]);
    assert_eq!(document.tables[1].cells, [["c", "d"]]);
    assert!(crate::security::enforce_table_cell_limit(&document, &limits).is_ok());
    let unpadded = document
        .processing_warnings
        .iter()
        .filter(|warning| {
            warning
                .message
                .ends_with("of tables with spans are not placed under their columns")
        })
        .count();
    assert_eq!(unpadded, 1, "{:?}", document.processing_warnings);
}

#[tokio::test]
async fn should_keep_list_numbering_nesting_and_links() {
    use crate::types::internal::ElementKind;

    let document = extract_chapter(
        r#"<ol><li>a<ul><li>nested</li></ul></li><li><a href="https://example.org">b</a></li></ol><ul><li>c</li></ul>"#,
        &ExtractionConfig::default(),
    )
    .await;

    let elements: Vec<(ElementKind, &str)> = document.elements.iter().map(|e| (e.kind, e.text.as_str())).collect();
    assert_eq!(
        elements,
        [
            (ElementKind::ListStart { ordered: true }, ""),
            (ElementKind::ListItem { ordered: true }, "a"),
            (ElementKind::ListStart { ordered: false }, ""),
            (ElementKind::ListItem { ordered: false }, "nested"),
            (ElementKind::ListEnd, ""),
            (ElementKind::ListItem { ordered: true }, "b"),
            (ElementKind::ListEnd, ""),
            (ElementKind::ListStart { ordered: false }, ""),
            (ElementKind::ListItem { ordered: false }, "c"),
            (ElementKind::ListEnd, ""),
        ]
    );
    assert_eq!(document.elements[5].annotations.len(), 1);
    let links: Vec<(&str, Option<&str>)> = document
        .uris
        .iter()
        .map(|uri| (uri.url.as_str(), uri.label.as_deref()))
        .collect();
    assert_eq!(links, [("https://example.org", Some("b"))]);
}

#[tokio::test]
async fn should_close_each_nested_quote_after_all_of_its_content() {
    use crate::types::internal::ElementKind;

    let epub = epub_with_members(
        r#"<item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/>"#,
        r#"<itemref idref="c1"/>"#,
        &[(
            "OEBPS/one.xhtml",
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>T</h1><blockquote><blockquote><p>a</p></blockquote><ul><li>b</li></ul></blockquote><p>c</p><blockquote><h2>d</h2><p>e</p></blockquote></body></html>"#,
        )],
    );

    let document = EpubExtractor::new()
        .extract_content(&epub, "application/epub+zip", &ExtractionConfig::default())
        .await
        .expect("EPUB extraction must succeed");

    let elements: Vec<(ElementKind, &str)> = document.elements.iter().map(|e| (e.kind, e.text.as_str())).collect();
    assert_eq!(
        elements,
        [
            (ElementKind::Heading { level: 1 }, "T"),
            (ElementKind::QuoteStart, ""),
            (ElementKind::QuoteStart, ""),
            (ElementKind::Paragraph, "a"),
            (ElementKind::QuoteEnd, ""),
            (ElementKind::ListStart { ordered: false }, ""),
            (ElementKind::ListItem { ordered: false }, "b"),
            (ElementKind::ListEnd, ""),
            (ElementKind::QuoteEnd, ""),
            (ElementKind::Paragraph, "c"),
            (ElementKind::QuoteStart, ""),
            (ElementKind::Heading { level: 2 }, "d"),
            (ElementKind::Paragraph, "e"),
            (ElementKind::QuoteEnd, ""),
        ]
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
#[tokio::test]
async fn should_classify_images_under_the_configured_limits() {
    use crate::extractors::markdown_utils::classification_fixture;
    use crate::types::ImageKind;

    let content = epub_with_image(&classification_fixture::png());
    let images = Some(crate::core::config::ImageExtractionConfig {
        extract_images: true,
        ..Default::default()
    });

    for (config, expected) in [
        (ExtractionConfig::default(), (ImageKind::Chart, 0.60)),
        (
            classification_fixture::limits_refusing_the_image(),
            (ImageKind::Unknown, 0.0),
        ),
    ] {
        let config = ExtractionConfig {
            images: images.clone(),
            ..config
        };
        let document = EpubExtractor::new()
            .extract_content(&content, "application/epub+zip", &config)
            .await
            .expect("extraction should succeed");

        let image = &document.images[0];
        assert_eq!(
            (image.image_kind, image.kind_confidence),
            (Some(expected.0), Some(expected.1))
        );
    }
}

fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect()
}

#[tokio::test]
async fn should_render_the_same_words_from_the_converter_and_from_the_elements() {
    let chapter = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>Stock report</h1><p>A <em>short</em> summary.</p><ul><li>First item</li><li>Second item</li></ul><blockquote><p>Quoted line</p></blockquote><table><tr><th>Name</th></tr><tr><td>Bolt</td></tr></table></body></html>"#;
    let epub = epub_with_members(
        r#"<item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/>"#,
        r#"<itemref idref="c1"/>"#,
        &[("OEBPS/one.xhtml", chapter)],
    );
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ..ExtractionConfig::default()
    };

    let document = EpubExtractor::new()
        .extract_content(&epub, "application/epub+zip", &config)
        .await
        .expect("EPUB extraction must succeed");

    let (converted, _, _) =
        crate::extraction::html::convert_html_to_text_checking_images(chapter, None, Some(OutputFormat::Markdown))
            .expect("conversion must succeed");
    let from_elements = crate::rendering::render_markdown(&document);
    assert_eq!(words(&converted), words(&from_elements));
}

fn element_texts(document: &InternalDocument) -> Vec<&str> {
    document.elements.iter().map(|element| element.text.as_str()).collect()
}

#[tokio::test]
async fn should_leave_page_chrome_out_of_markdown_only_by_default() {
    let body = "<header>Running head</header><nav><p>Links</p></nav><p>Body</p>";

    let markdown = extract_chapter(body, &uncached(OutputFormat::Markdown)).await;
    let plain = extract_chapter(body, &uncached(OutputFormat::Plain)).await;

    assert_eq!(element_texts(&markdown), ["Body"]);
    assert_eq!(element_texts(&plain), ["Running head", "Links", "Body"]);
}

#[tokio::test]
async fn should_apply_the_callers_html_options_to_every_output() {
    let config = ExtractionConfig {
        html_options: Some(html_to_markdown_rs::ConversionOptions {
            exclude_selectors: vec![".ad".to_string()],
            ..Default::default()
        }),
        ..Default::default()
    };

    let document = extract_chapter(r#"<div class="ad"><div>Buy</div><p>now</p></div><p>Kept</p>"#, &config).await;

    assert_eq!(element_texts(&document), ["Kept"]);
}

#[tokio::test]
async fn should_not_bring_back_a_chapter_that_is_left_out_whole() {
    let document = extract_chapter("<nav><p>Links</p></nav>", &uncached(OutputFormat::Markdown)).await;

    assert_eq!(element_texts(&document), Vec::<&str>::new());
}

#[tokio::test]
async fn should_keep_rules_and_task_boxes_for_markdown() {
    let document = extract_chapter(
        r#"<p>a</p><hr/><ul><li><input type="checkbox" checked="checked"/>done</li><li><input type="checkbox"/>open</li></ul>"#,
        &uncached(OutputFormat::Markdown),
    )
    .await;

    assert!(document.elements[1].is_thematic_break(), "{:?}", document.elements);
    let tasks: Vec<(&str, bool)> = document
        .elements
        .iter()
        .filter_map(|element| Some((element.text.as_str(), element.task_state()?)))
        .collect();
    assert_eq!(tasks, [("done", true), ("open", false)]);
}

#[tokio::test]
async fn should_write_an_equation_in_its_sentence_and_record_it() {
    let document = extract_chapter(
        r#"<h2><em>Title</em></h2><p>See <math xmlns="http://www.w3.org/1998/Math/MathML"><mi>x</mi></math> now.</p>"#,
        &uncached(OutputFormat::Markdown),
    )
    .await;

    assert_eq!(element_texts(&document), ["Title", "See $x$ now."]);
    assert_eq!(document.elements[0].annotations, [crate::types::builder::italic(0, 5)]);
    let formulas: Vec<&str> = document.recorded_formulas.iter().map(|f| f.latex.as_str()).collect();
    assert_eq!(formulas, ["x"]);
}

fn epub_with_body(body: &str) -> Vec<u8> {
    let chapter = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml">{body}</html>"#);
    epub_with_members(
        r#"<item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/>"#,
        r#"<itemref idref="c1"/>"#,
        &[("OEBPS/one.xhtml", chapter.as_str())],
    )
}

const INDENTED_BODY: &str = "<body><div>\n      <em>Od und leer das Meer</em>.<a href=\"#note-4\">*</a>\n</div></body>";
const INDENTED_BODY_HTML: &str = r##"<em>Od und leer das Meer</em>.<a href="#note-4">*</a>"##;

fn uncached(output_format: OutputFormat) -> ExtractionConfig {
    ExtractionConfig {
        output_format,
        use_cache: false,
        ..Default::default()
    }
}

#[tokio::test]
async fn should_keep_link_and_emphasis_of_an_indented_chapter_in_html() {
    let result = crate::core::extractor::extract_bytes(
        &epub_with_body(INDENTED_BODY),
        "application/epub+zip",
        &uncached(OutputFormat::Html),
    )
    .await
    .expect("EPUB extraction must succeed");

    assert!(result.content.contains(INDENTED_BODY_HTML), "{}", result.content);
}

#[cfg(feature = "email")]
#[tokio::test]
async fn should_keep_link_and_emphasis_of_an_attached_epub() {
    use base64::Engine as _;

    let encoded = base64::engine::general_purpose::STANDARD.encode(epub_with_body(INDENTED_BODY));
    let message = format!(
        "Subject: Book\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\nSee the book.\r\n\
         --b\r\nContent-Type: application/epub+zip\r\nContent-Disposition: attachment; filename=\"book.epub\"\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n{encoded}\r\n--b--\r\n"
    );

    for (output_format, expected) in [
        (OutputFormat::Markdown, "*Od und leer das Meer*.[*](#note-4)"),
        (OutputFormat::Html, INDENTED_BODY_HTML),
    ] {
        let result =
            crate::core::extractor::extract_bytes(message.as_bytes(), "message/rfc822", &uncached(output_format))
                .await
                .expect("message extraction must succeed");

        assert!(result.content.contains(expected), "{}", result.content);
    }
}

#[tokio::test]
async fn should_keep_the_link_of_a_list_item() {
    let epub = epub_with_body(
        "<body><ul>\n  <li>\n    See <a href=\"https://example.org/x\">the paper</a>.\n  </li></ul></body>",
    );
    let doc = EpubExtractor::new()
        .extract_content(&epub, "application/epub+zip", &ExtractionConfig::default())
        .await
        .unwrap();

    let item = doc
        .elements
        .iter()
        .find(|element| element.text == "See the paper.")
        .expect("the list item is an element");
    let [link] = item.annotations.as_slice() else {
        panic!("{:?}", item.annotations);
    };
    assert_eq!(&item.text[link.start as usize..link.end as usize], "the paper");
    let uris: Vec<_> = doc
        .uris
        .iter()
        .map(|uri| (uri.url.as_str(), uri.label.as_deref()))
        .collect();
    assert_eq!(uris, [("https://example.org/x", Some("the paper"))]);
}

#[tokio::test]
async fn should_place_emphasis_after_an_accented_letter_in_an_indented_paragraph() {
    let epub = epub_with_body(
        "<body>\n    <p>\n      Caf\u{e9}   noir, <em>tr\u{e8}s fort</em>, <a href=\"#n\">\u{e9}t\u{e9}</a>.\n    </p>\n</body>",
    );
    let doc = EpubExtractor::new()
        .extract_content(&epub, "application/epub+zip", &ExtractionConfig::default())
        .await
        .expect("EPUB extraction must succeed");

    let paragraph = doc
        .elements
        .iter()
        .find(|element| !element.annotations.is_empty())
        .expect("an annotated paragraph");
    assert_eq!(paragraph.text, "Caf\u{e9} noir, tr\u{e8}s fort, \u{e9}t\u{e9}.");
    let spans: Vec<&str> = paragraph
        .annotations
        .iter()
        .map(|a| &paragraph.text[a.start as usize..a.end as usize])
        .collect();
    assert_eq!(spans, ["tr\u{e8}s fort", "\u{e9}t\u{e9}"]);

    let links: Vec<(&str, Option<&str>)> = doc
        .uris
        .iter()
        .map(|uri| (uri.url.as_str(), uri.label.as_deref()))
        .collect();
    assert_eq!(links, [("#n", Some("\u{e9}t\u{e9}"))]);
}

#[tokio::test]
async fn should_keep_the_formatting_and_links_of_table_cells() {
    use crate::types::TableCellAnnotation;
    use crate::types::builder::{bold, link};

    let document = extract_chapter(
        r#"<table><tr><td colspan="2"><b>Head</b></td></tr><tr><td>a</td><td><a href="https://example.org/">site</a></td></tr></table>"#,
        &ExtractionConfig::default(),
    )
    .await;

    assert_eq!(document.tables[0].cells, [["Head", ""], ["a", "site"]]);
    assert_eq!(
        document.tables[0].cell_annotations,
        [
            TableCellAnnotation {
                row: 0,
                col: 0,
                annotation: bold(0, 4),
            },
            TableCellAnnotation {
                row: 1,
                col: 1,
                annotation: link(0, 4, "https://example.org/", None),
            },
        ]
    );
    let uris: Vec<&str> = document.uris.iter().map(|uri| uri.url.as_str()).collect();
    assert_eq!(uris, ["https://example.org/"]);
}

#[tokio::test]
async fn should_keep_the_text_after_an_empty_pre_element() {
    let document = extract_chapter(
        "<p>Before words.</p><pre/><h4>Alpha line.</h4><p>After words.</p>",
        &ExtractionConfig::default(),
    )
    .await;

    let texts: Vec<&str> = document
        .elements
        .iter()
        .map(|element| element.text.as_str())
        .filter(|text| !text.is_empty())
        .collect();
    assert_eq!(texts, ["Before words.", "Alpha line.", "After words."]);
}

#[tokio::test]
async fn should_keep_cell_formatting_when_column_padding_is_undone() {
    use crate::types::TableCellAnnotation;

    let config = ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_table_cells: 6,
            ..Default::default()
        }),
        ..Default::default()
    };

    let document = extract_chapter(
        concat!(
            r#"<table><tr><td colspan="3">a</td></tr><tr><td><b>b</b></td></tr></table>"#,
            "<table><tr><td>c</td><td>d</td></tr></table>"
        ),
        &config,
    )
    .await;

    assert_eq!(document.tables[0].cells, [["a"], ["b"]]);
    assert_eq!(
        document.tables[0].cell_annotations,
        [TableCellAnnotation {
            row: 1,
            col: 0,
            annotation: crate::types::builder::bold(0, 1),
        }]
    );
}

#[tokio::test]
async fn should_extract_only_manifest_declared_local_objects_once() {
    let epub = epub_with_members(
        r#"<item id="chapter" href="chapter.xhtml" media-type="application/xhtml+xml"/>
           <item id="objects" href="objects.xhtml" media-type="application/xhtml+xml"/>
           <item id="note" href="notes/item.txt" media-type="text/plain"/>
           <item id="linked" href="linked.txt" media-type="text/plain"/>
           <item id="encrypted" href="secret.txt" media-type="text/plain"/>"#,
        r#"<itemref idref="chapter"/><itemref idref="objects"/>"#,
        &[
            (
                "OEBPS/chapter.xhtml",
                r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
                <p>Book chapter</p>
                <object data="chapter.xhtml"/>
                <object data="unlisted.txt"><p>Visible fallback</p></object>
                <object data="secret.txt"/>
                <object data="https://example.invalid/linked.txt"/>
                <p><a href="linked.txt">Ordinary link</a></p>
                </body></html>"#,
            ),
            (
                "OEBPS/objects.xhtml",
                r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
                <object data="notes/item.txt"/><object data="notes/./item.txt"/>
                </body></html>"#,
            ),
            ("OEBPS/notes/item.txt", "Child document text"),
            ("OEBPS/linked.txt", "Only linked"),
            ("OEBPS/unlisted.txt", "No manifest entry"),
            ("OEBPS/secret.txt", "Encrypted member"),
            (
                "META-INF/encryption.xml",
                r#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container"
                 xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><enc:EncryptedData>
                 <enc:CipherData><enc:CipherReference URI="OEBPS/secret.txt"/></enc:CipherData>
                 </enc:EncryptedData></encryption>"#,
            ),
        ],
    );
    let extractor = EpubExtractor::new();
    let mut config = uncached(OutputFormat::Markdown);
    let doc = extractor
        .extract_content(&epub, "application/epub+zip", &config)
        .await
        .expect("extract EPUB and its object");
    let [child] = doc.children.as_deref().expect("children") else {
        panic!("expected exactly one object child");
    };
    assert_eq!(child.path, "OEBPS/notes/item.txt");
    assert_eq!(child.mime_type, "text/plain");
    assert_eq!(child.result.content.trim(), "Child document text");
    assert!(doc.elements.iter().any(|element| element.text == "Visible fallback"));

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("object-children.epub");
    std::fs::write(&path, &epub).unwrap();
    let result = crate::core::extractor::extract_file(&path, None, &config)
        .await
        .expect("extract EPUB through the public path API");
    let [child] = result.children.as_slice() else {
        panic!("expected one child in the public result");
    };
    assert_eq!(child.path, "OEBPS/notes/item.txt");
    assert!(result.content.contains("Visible fallback"));

    config.max_embedded_file_bytes = Some(8);
    let limited = extractor
        .extract_content(&epub, "application/epub+zip", &config)
        .await
        .expect("extract EPUB with limited child size");
    assert!(limited.children.is_none());
    assert!(
        limited
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains("Could not read embedded"))
    );
    assert!(
        limited
            .elements
            .iter()
            .any(|element| element.text == "Visible fallback")
    );

    config.max_embedded_file_bytes = None;
    config.max_archive_depth = 0;
    let doc = extractor
        .extract_content(&epub, "application/epub+zip", &config)
        .await
        .expect("extract EPUB at depth zero");
    assert!(doc.children.is_none());
    assert!(doc.elements.iter().any(|element| element.text == "Visible fallback"));
}
