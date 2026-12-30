use super::*;

#[tokio::test]
async fn test_rtf_extractor_plugin_interface() {
    let extractor = RtfExtractor::new();
    assert_eq!(extractor.name(), "rtf-extractor");
    assert_eq!(extractor.version(), env!("CARGO_PKG_VERSION"));
    assert_eq!(extractor.supported_mime_types(), &["application/rtf"]);
    assert_eq!(extractor.priority(), 50);
}

#[test]
fn test_simple_rtf_extraction() {
    let _extractor = RtfExtractor;
    let rtf_content = r#"{\rtf1 Hello World}"#;
    let (extracted, _, _, _, _) = extract_text_from_rtf(rtf_content, false);
    assert!(extracted.contains("Hello") || extracted.contains("World"));
}

#[test]
fn test_plain_text_no_image_markdown() {
    let rtf_content = r#"{\rtf1 Before image {\pict\jpegblip\picw100\pich100 ffd8ffe0} After image}"#;
    let (plain, _, _, _, _) = extract_text_from_rtf(rtf_content, true);
    assert!(!plain.contains("!["), "Plain text should not contain image markdown");
    assert!(
        !plain.contains("]("),
        "Plain text should not contain image markdown links"
    );

    let (md, _, _, _, _) = extract_text_from_rtf(rtf_content, false);
    assert!(md.contains("![image]"), "Markdown output should contain image markers");
}

#[test]
fn should_extract_shppict_primary_without_nonshppict_fallback_duplicate() {
    let rtf_content = concat!(
        r"{\rtf1",
        r"{\*\shppict{\pict\pngblip 89504e47}}",
        r"{\nonshppict{\pict\pngblip 89504e47}}",
        r"}"
    );

    let (_, _, images, _, _) = extract_text_from_rtf(rtf_content, true);

    assert_eq!(images.len(), 1);
    assert_eq!(images[0].data, b"\x89PNG");
}

#[test]
fn should_pair_shppict_fallback_across_escaped_line_break() {
    let rtf_content = concat!(
        r"{\rtf1",
        r"{\*\shppict{\pict\pngblip 89504e47}}",
        "\\\r\n  ",
        r"{\nonshppict{\pict\pngblip 89504e47}}",
        r"}"
    );

    let (_, _, images, _, _) = extract_text_from_rtf(rtf_content, true);

    assert_eq!(images.len(), 1);
    assert_eq!(images[0].data, b"\x89PNG");
}

#[test]
fn should_extract_property_bearing_shppict_without_nonshppict_fallback_duplicate() {
    let rtf_content = concat!(
        r"{\rtf1",
        r"{\*\shppict{\pict{\*\picprop{\sp{\sn wzDescription}{\sv label}}}\pngblip 89504e47}}",
        r"{\nonshppict{\pict\pngblip 89504e47}}",
        r"}"
    );

    let (_, _, images, _, _) = extract_text_from_rtf(rtf_content, true);

    assert_eq!(images.len(), 1);
    assert_eq!(images[0].data, b"\x89PNG");
}

#[test]
fn should_extract_standalone_nonshppict_image() {
    let rtf_content = r"{\rtf1{\nonshppict{\pict\pngblip 89504e47}}}";

    let (_, _, images, _, _) = extract_text_from_rtf(rtf_content, true);

    assert_eq!(images.len(), 1);
    assert_eq!(images[0].data, b"\x89PNG");
}

#[test]
fn should_use_nonshppict_fallback_when_shppict_is_not_decodable() {
    let rtf_content = concat!(
        r"{\rtf1",
        r"{\*\shppict{\pict\pngblip not-hex}}",
        r"{\nonshppict{\pict\pngblip 89504e47}}",
        r"}"
    );

    let (_, _, images, _, _) = extract_text_from_rtf(rtf_content, true);

    assert_eq!(images.len(), 1);
    assert_eq!(images[0].data, b"\x89PNG");
}

#[tokio::test]
async fn should_extract_binary_picture_payload() {
    let mut rtf = br"{\rtf1{\pict\pngblip\bin8 ".to_vec();
    rtf.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    rtf.extend_from_slice(b"}}AFTER");

    let document = RtfExtractor::new()
        .extract_content(&rtf, "application/rtf", &ExtractionConfig::default())
        .await
        .expect("RTF extraction must succeed");

    assert_eq!(document.images.len(), 1);
    assert_eq!(document.images[0].data.as_ref(), b"\x89PNG\r\n\x1a\n");
}

#[tokio::test]
async fn should_reject_binary_picture_expansion_before_exceeding_content_limit() {
    let mut rtf = br"{\rtf1{\pict\pngblip\bin8 ".to_vec();
    rtf.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    rtf.extend_from_slice(b"}}AFTER");
    let config = ExtractionConfig {
        security_limits: Some(crate::security::SecurityLimits {
            max_content_size: rtf.len(),
            ..Default::default()
        }),
        ..Default::default()
    };

    let error = RtfExtractor::new()
        .extract_content(&rtf, "application/rtf", &config)
        .await
        .expect_err("binary expansion must respect max_content_size");

    assert!(
        error.to_string().contains("Content too large"),
        "unexpected error: {error}"
    );
}

#[test]
fn should_not_expand_escaped_bin_text_as_a_binary_control_word() {
    let input = br"{\rtf1 literal \\bin4 ABCD}";
    let mut budget = SecurityBudget::from_limits(&crate::security::SecurityLimits::default());

    assert_eq!(
        expand_binary_payloads(input, &mut budget)
            .expect("escaped control word must not consume budget")
            .as_ref(),
        input
    );
}

#[test]
fn test_plain_text_table_uses_pipes() {
    let rtf_content = r#"{\rtf1 {\trowd Cell1\cell Cell2\cell\row}}"#;
    let (plain, tables, _, _, _) = extract_text_from_rtf(rtf_content, true);
    assert!(
        plain.contains("[TABLE_ROW]"),
        "Plain text should contain table row placeholder, got: {}",
        plain
    );
    assert!(!tables.is_empty(), "Tables should still be extracted");
}

#[test]
fn test_rtf_bold_formatting_extraction() {
    let rtf_content = r#"{\rtf1 Normal {\b Bold text} more normal}"#;
    let (_, _, _, _, formatting) = extract_text_from_rtf(rtf_content, false);
    let has_bold = formatting.spans.iter().any(|s| s.bold);
    assert!(has_bold, "Should detect bold formatting in RTF");
}

#[test]
fn test_rtf_italic_formatting_extraction() {
    let rtf_content = r#"{\rtf1 Normal {\i Italic text} more normal}"#;
    let (_, _, _, _, formatting) = extract_text_from_rtf(rtf_content, false);
    let has_italic = formatting.spans.iter().any(|s| s.italic);
    assert!(has_italic, "Should detect italic formatting in RTF");
}

#[test]
fn test_rtf_underline_formatting_extraction() {
    let rtf_content = r#"{\rtf1 Normal {\ul Underlined text} more normal}"#;
    let (_, _, _, _, formatting) = extract_text_from_rtf(rtf_content, false);
    let has_underline = formatting.spans.iter().any(|s| s.underline);
    assert!(has_underline, "Should detect underline formatting in RTF");
}

#[test]
fn test_rtf_color_table_extraction() {
    let rtf_content = r#"{\rtf1{\colortbl;\red255\green0\blue0;\red0\green255\blue0;}Normal {\cf1 Red text} more}"#;
    let (_, _, _, _, formatting) = extract_text_from_rtf(rtf_content, false);
    assert!(
        formatting.color_table.len() >= 2,
        "Should parse at least 2 color entries"
    );
    assert_eq!(formatting.color_table[1], "#ff0000", "First color should be red");
}

#[test]
fn test_rtf_header_footer_extraction() {
    let rtf_content = r#"{\rtf1{\header My Header Text}{\footer My Footer Text}Body text}"#;
    let (_, _, _, _, formatting) = extract_text_from_rtf(rtf_content, false);
    assert!(!formatting.header_texts.is_empty(), "Should extract header text");
    assert!(!formatting.footer_texts.is_empty(), "Should extract footer text");
    assert!(
        formatting
            .header_texts
            .first()
            .map_or("", String::as_str)
            .contains("Header"),
        "Header text should contain 'Header'"
    );
    assert!(
        formatting
            .footer_texts
            .first()
            .map_or("", String::as_str)
            .contains("Footer"),
        "Footer text should contain 'Footer'"
    );
}

#[tokio::test]
async fn test_rtf_document_structure_with_annotations() {
    let rtf_content = r#"{\rtf1 Normal text\par {\b Bold paragraph}\par More normal text}"#;
    let extractor = RtfExtractor::new();
    let config = ExtractionConfig {
        include_document_structure: true,
        ..Default::default()
    };
    let result = extractor
        .extract_content(rtf_content.as_bytes(), "application/rtf", &config)
        .await
        .expect("RTF extraction failed");
    let result =
        crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);
    assert!(result.document.is_some(), "Should produce document structure");
    let doc = result.document.unwrap();
    assert!(!doc.nodes.is_empty(), "Document structure should have nodes");
}

#[test]
fn test_bookmark_hyperlink_boundaries() {
    let rtf_content = r#"{\rtf1\ansi
\pard
{\*\bkmkstart bookmark_1}Bookmark_1{\*\bkmkend bookmark_1}
\par
\pard
{\field{\*\fldinst { HYPERLINK  \\l "bookmark_1" }}{\fldrslt{click me}}}
\par
}"#;
    let (text, _, _, _, formatting) = extract_text_from_rtf(rtf_content, false);
    assert!(!formatting.hyperlinks.is_empty(), "Should have hyperlinks");
    let (start, end, ref url) = formatting.hyperlinks[0];
    let link_text = &text[start..end];
    assert_eq!(
        link_text, "click me",
        "Hyperlink should cover 'click me', got: {:?}",
        link_text
    );
    assert_eq!(url, "#bookmark_1");
}

/// The window and the screen tip of a link are not a part of its address.
#[test]
fn a_hyperlink_with_switches_keeps_its_address() {
    for (instruction, target) in [
        (
            r#"HYPERLINK "https://example.com/?a=1&b=2" \\t "_blank" "#,
            "https://example.com/?a=1&b=2",
        ),
        (
            r#"HYPERLINK "https://example.com/page" \\l "part" \\o "A tip""#,
            "https://example.com/page#part",
        ),
    ] {
        let rtf = format!(r"{{\rtf1\ansi {{\field{{\*\fldinst {instruction}}}{{\fldrslt {{link}}}}}}\par}}");
        let (text, _, _, _, formatting) = extract_text_from_rtf(&rtf, false);
        let links: Vec<_> = formatting
            .hyperlinks
            .iter()
            .map(|(start, end, url)| (&text[*start..*end], url.as_str()))
            .collect();
        assert_eq!(links, [("link", target)], "{instruction}");
    }
}

#[test]
fn test_rtf_ansicpg1251_hex_escape_extraction() {
    let rtf_content =
        r#"{\rtf1\ansi\ansicpg1251\deff0{\fonttbl{\f0\fnil\fcharset204 Arial;}}\f0 \'cf\'f0\'e8\'e2\'e5\'f2}"#;
    let (text, _, _, _, _) = extract_text_from_rtf(rtf_content, true);

    assert!(text.contains("Привет"), "expected readable Cyrillic, got: {text:?}");
    assert!(
        !text.contains("Ïðèâåò"),
        "should not decode CP1251 bytes as Windows-1252"
    );
}

#[test]
fn test_rtf_fcharset_overrides_ansicpg() {
    // \ansicpg1252 (Latin) but the active font declares \fcharset204 (Cyrillic).
    // The font's fcharset must win over the document-level \ansicpg.
    let rtf_content =
        r#"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\fnil\fcharset204 Arial;}}\f0 \'cf\'f0\'e8\'e2\'e5\'f2}"#;
    let (text, _, _, _, _) = extract_text_from_rtf(rtf_content, true);

    assert!(
        text.contains("Привет"),
        "fcharset204 on the active font should decode as cp1251, got: {text:?}"
    );
    assert!(
        !text.contains("Ïðèâåò"),
        "should not decode CP1251 bytes as Windows-1252 from \\ansicpg, got: {text:?}"
    );
}

#[test]
fn test_rtf_fcharset_font_switch_mid_document() {
    // f0 is Cyrillic (fcharset204), f1 is Greek (fcharset161). Each run must
    // decode per the font active at that point in the document.
    let rtf_content = r#"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\fnil\fcharset204 Arial;}{\f1\fnil\fcharset161 Arial;}}\f0 \'cf\'f0\'e8\'e2\'e5\'f2 \f1 \'e3\'e5\'e9\'e1}"#;
    let (text, _, _, _, _) = extract_text_from_rtf(rtf_content, true);

    assert!(
        text.contains("Привет"),
        "f0 run should decode via fcharset204 (cp1251), got: {text:?}"
    );
    assert!(
        text.contains("γεια"),
        "f1 run should decode via fcharset161 (cp1253), got: {text:?}"
    );
}

#[test]
fn test_rtf_fcharset_ignores_cpg_on_same_font() {
    // Per spec, \cpgN on a font entry is ignored when \fcharsetN is present.
    let rtf_content =
        r#"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\fnil\fcharset204\cpg1252 Arial;}}\f0 \'cf\'f0\'e8\'e2\'e5\'f2}"#;
    let (text, _, _, _, _) = extract_text_from_rtf(rtf_content, true);

    assert!(
        text.contains("Привет"),
        "\\fcharset204 must win over the redundant \\cpg1252 on the same font, got: {text:?}"
    );
}

#[test]
fn test_rtf_fcharset_falls_back_to_ansicpg_when_font_has_none() {
    // f0 declares no \fcharset at all, so decoding must fall back to \ansicpg1251.
    let rtf_content = r#"{\rtf1\ansi\ansicpg1251\deff0{\fonttbl{\f0\fnil Arial;}}\f0 \'cf\'f0\'e8\'e2\'e5\'f2}"#;
    let (text, _, _, _, _) = extract_text_from_rtf(rtf_content, true);

    assert!(
        text.contains("Привет"),
        "font with no \\fcharset should fall back to \\ansicpg1251, got: {text:?}"
    );
}

#[test]
fn test_rtf_fcharset_deff_alone_is_sufficient() {
    // No explicit \f0 before the text run: \deff0 alone must select the default font.
    let rtf_content =
        r#"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\fnil\fcharset204 Arial;}}\'cf\'f0\'e8\'e2\'e5\'f2}"#;
    let (text, _, _, _, _) = extract_text_from_rtf(rtf_content, true);

    assert!(
        text.contains("Привет"),
        "\\deff0 alone should select font 0's fcharset204 (cp1251), got: {text:?}"
    );
}

#[test]
fn test_rtf_ansicpg932_multibyte_run() {
    let rtf_content = r#"{\rtf1\ansi\ansicpg932\deff0{\fonttbl{\f0\fnil\fcharset128 MS Mincho;}}\f0 \'93\'fa\'96\'7b}"#;
    let (text, _, _, _, _) = extract_text_from_rtf(rtf_content, true);

    assert!(
        text.contains("日本"),
        "adjacent escapes should decode as one Shift-JIS run, got: {text:?}"
    );
    assert!(!text.contains('\u{FFFD}'), "run must not decode byte-by-byte");
}

#[test]
fn test_rtf_hex_escape_run_split_by_newline() {
    let rtf_content = "{\\rtf1\\ansi\\ansicpg932 \\'93\r\n\\'fa}";
    let (text, _, _, _, _) = extract_text_from_rtf(rtf_content, true);

    assert!(
        text.contains('日'),
        "a line wrap between the bytes of one character must not split the run, got: {text:?}"
    );
    assert!(!text.contains('\u{FFFD}'), "wrapped run must not decode as U+FFFD");
}

#[test]
fn test_rtf_ansicpg_codepage_table() {
    let cases = [
        (1251, r"\'cf\'f0\'e8\'e2\'e5\'f2", "Привет"),
        (932, r"\'93\'fa\'96\'7b", "日本"),
        (936, r"\'c4\'e3\'ba\'c3", "你好"),
        (874, r"\'a1", "ก"),
        (866, r"\'80\'81", "АБ"),
        (20866, r"\'e1\'e2", "АБ"),
        // Unknown codepage falls back to Windows-1252.
        (1717, r"\'e9", "é"),
    ];
    for (codepage, escapes, expected) in cases {
        let rtf_content = format!(r"{{\rtf1\ansi\ansicpg{codepage} {escapes}}}");
        let (text, _, _, _, _) = extract_text_from_rtf(&rtf_content, true);
        assert!(
            text.contains(expected),
            "codepage {codepage}: expected {expected:?}, got: {text:?}"
        );
    }
}

#[test]
fn test_rtf_multibyte_formatting_span_alignment() {
    let rtf_content = r#"{\rtf1\ansi\ansicpg932 before {\b \'93\'fa\'96\'7b} after}"#;
    let (text, _, _, _, formatting) = extract_text_from_rtf(rtf_content, false);
    let bold_spans: Vec<_> = formatting.spans.iter().filter(|s| s.bold).collect();
    assert!(!bold_spans.is_empty(), "Should have bold spans");
    let span = &bold_spans[0];
    let bold_text = &text[span.start..span.end];
    assert_eq!(
        bold_text, "日本",
        "Bold span should exactly cover the decoded multi-byte run, got: {bold_text:?}"
    );
}

#[test]
fn test_bold_italic_span_alignment() {
    let rtf_content = r#"{\rtf1 Normal {\b bold text} more normal}"#;
    let (text, _, _, _, formatting) = extract_text_from_rtf(rtf_content, false);
    let bold_spans: Vec<_> = formatting.spans.iter().filter(|s| s.bold).collect();
    assert!(!bold_spans.is_empty(), "Should have bold spans");
    let span = &bold_spans[0];
    let bold_text = &text[span.start..span.end];
    assert_eq!(
        bold_text, "bold text",
        "Bold span should exactly cover 'bold text', got: {:?}",
        bold_text
    );
}

#[test]
fn test_italic_span_alignment() {
    let rtf_content = r#"{\rtf1 Normal {\i italic text} more normal}"#;
    let (text, _, _, _, formatting) = extract_text_from_rtf(rtf_content, false);
    let italic_spans: Vec<_> = formatting.spans.iter().filter(|s| s.italic).collect();
    assert!(!italic_spans.is_empty(), "Should have italic spans");
    let span = &italic_spans[0];
    let italic_text = &text[span.start..span.end];
    assert_eq!(
        italic_text, "italic text",
        "Italic span should exactly cover 'italic text', got: {:?}",
        italic_text
    );
}

#[test]
fn test_bold_and_italic_span_alignment() {
    let rtf_content = r#"{\rtf1 {\b bold }{\b\i and italics} end}"#;
    let (text, _, _, _, formatting) = extract_text_from_rtf(rtf_content, false);
    let bold_spans: Vec<_> = formatting.spans.iter().filter(|s| s.bold).collect();
    assert!(!bold_spans.is_empty(), "Should have bold spans");
    let full_bold: String = bold_spans
        .iter()
        .map(|s| &text[s.start..s.end])
        .collect::<Vec<_>>()
        .join("");
    assert!(
        full_bold.contains("bold"),
        "Bold text should include 'bold', got: {:?}",
        full_bold
    );
    let bi_spans: Vec<_> = formatting.spans.iter().filter(|s| s.bold && s.italic).collect();
    assert!(!bi_spans.is_empty(), "Should have bold+italic spans");
    let bi_text = &text[bi_spans[0].start..bi_spans[0].end];
    assert_eq!(
        bi_text, "and italics",
        "Bold+italic span should cover 'and italics', got: {:?}",
        bi_text
    );
}

#[test]
fn test_formatting_with_paragraph_breaks() {
    let rtf_content = r#"{\rtf1 Normal text\par {\b bold}\par {\i italics}\par }"#;
    let (text, _, _, _, formatting) = extract_text_from_rtf(rtf_content, true);
    let bold_spans: Vec<_> = formatting.spans.iter().filter(|s| s.bold).collect();
    if !bold_spans.is_empty() {
        let span = &bold_spans[0];
        assert!(
            span.end <= text.len(),
            "Bold span end {} exceeds text length {}",
            span.end,
            text.len()
        );
        let bold_text = &text[span.start..span.end];
        assert_eq!(bold_text, "bold", "Bold span should cover 'bold', got: {:?}", bold_text);
    }
    let italic_spans: Vec<_> = formatting.spans.iter().filter(|s| s.italic).collect();
    if !italic_spans.is_empty() {
        let span = &italic_spans[0];
        assert!(
            span.end <= text.len(),
            "Italic span end {} exceeds text length {}",
            span.end,
            text.len()
        );
        let italic_text = &text[span.start..span.end];
        assert_eq!(
            italic_text, "italics",
            "Italic span should cover 'italics', got: {:?}",
            italic_text
        );
    }
}

#[test]
fn test_bookmark_hyperlink_with_formatting() {
    let rtf_content = r#"{\rtf1\ansi
\pard
{\*\bkmkstart bookmark_1}Bookmark_1{\*\bkmkend bookmark_1}
\par
\pard
{\field{\*\fldinst { HYPERLINK  \\l "bookmark_1" }}{\fldrslt {\cf1\ul click me}}}
\par
}"#;
    let (text, _, _, _, formatting) = extract_text_from_rtf(rtf_content, false);
    assert!(!formatting.hyperlinks.is_empty(), "Should have hyperlinks");
    let (start, end, ref url) = formatting.hyperlinks[0];
    let link_text = &text[start..end];
    assert_eq!(
        link_text, "click me",
        "Hyperlink should cover 'click me', got: {:?}",
        link_text
    );
    assert_eq!(url, "#bookmark_1");
}

#[test]
fn test_bookmark_hyperlink_with_extra_spaces() {
    let rtf_content = r#"{\rtf1\ansi
\pard
{\*\bkmkstart bookmark_1}Bookmark_1{\*\bkmkend bookmark_1}
\par
\pard
Some  text  before {\field{\*\fldinst { HYPERLINK  \\l "bookmark_1" }}{\fldrslt {\cf1\ul click me}}} after
\par
}"#;
    let (text, _, _, _, formatting) = extract_text_from_rtf(rtf_content, false);
    assert!(!formatting.hyperlinks.is_empty(), "Should have hyperlinks");
    let (start, end, ref url) = formatting.hyperlinks[0];
    let link_text = &text[start..end];
    assert_eq!(
        link_text, "click me",
        "Hyperlink should cover 'click me', got: {:?}",
        link_text
    );
    assert_eq!(url, "#bookmark_1");
}

#[test]
fn test_listtext_ordered_detection() {
    let rtf_content = r#"{\rtf1\ansi
\pard\ilvl0\ls1{\listtext 1.\tab}First item\par
\pard\ilvl0\ls1{\listtext 2.\tab}Second item\par
}"#;
    let (_text, _, _, metas, _) = extract_text_from_rtf(rtf_content, true);
    let ordered_items: Vec<_> = metas.iter().filter(|m| m.ordered && m.list_level.is_some()).collect();
    assert!(
        !ordered_items.is_empty(),
        "Should have ordered list items, metas: {:?}",
        metas
    );
}

#[test]
fn test_bookmark_hyperlink_end_to_end() {
    let rtf_content = r#"{\rtf1\ansi
\pard
{\*\bkmkstart bookmark_1}Bookmark_1{\*\bkmkend bookmark_1}
\par
\pard
{\field{\*\fldinst { HYPERLINK  \\l "bookmark_1" }}{\fldrslt{click me}}}
\par
}"#;
    let doc = RtfExtractor::build_internal_document(rtf_content, true);
    for elem in &doc.elements {
        for ann in &elem.annotations {
            if let crate::types::document_structure::AnnotationKind::Link { ref url, .. } = ann.kind {
                let link_text = &elem.text[ann.start as usize..ann.end as usize];
                assert_eq!(
                    link_text, "click me",
                    "E2E: Hyperlink should cover 'click me', got: {:?}",
                    link_text
                );
                assert_eq!(url, "#bookmark_1");
            }
        }
    }
}

#[test]
fn test_bookmark_hyperlink_rendered_markdown() {
    let rtf_content = r#"{\rtf1\ansi
\pard
{\*\bkmkstart bookmark_1}Bookmark_1{\*\bkmkend bookmark_1}
\par
\pard
{\field{\*\fldinst { HYPERLINK  \\l "bookmark_1" }}{\fldrslt{click me}}}
\par
}"#;
    let doc = RtfExtractor::build_internal_document(rtf_content, false);
    let rendered = crate::rendering::render_markdown(&doc);
    assert!(
        rendered.contains("[click me](#bookmark_1)"),
        "Should render as [click me](#bookmark_1), got: {:?}",
        rendered
    );
    assert!(
        !rendered.contains("[click m](#bookmark_1)e"),
        "Link boundary should not be off by one"
    );
}

#[test]
fn test_fake_doc_table_extraction() {
    let rtf_content = r#"{\rtf1\ansi\deff0
{\pard \ql \f0 \sa180 \li0 \fi0 \outlinelevel0 \b \fs36 My First Heading\par}
{\pard \ql \f0 \sa180 \li0 \fi0 My first paragraph.\par}
{\pard \sa180 \li0 \fi0 \b Table Example:\par}
{\trowd\cellx3000\cellx6000
\pard\intbl\qc\fs20 Column 1\cell Column 2\cell\row
\pard\intbl\qc\fs20 Row 1, Cell 1\cell Row 1, Cell 2\cell\row
\pard\intbl\qc\fs20 Row 2, Cell 1\cell Row 2, Cell 2\cell\row
}
}"#;
    let (_text, tables, _, metas, _) = extract_text_from_rtf(rtf_content, true);
    assert!(!tables.is_empty(), "Should extract at least one table");
    assert_eq!(
        tables[0].cells.len(),
        3,
        "Table should have 3 rows (header + 2 data), got: {:?}",
        tables[0].cells
    );
    assert!(_text.contains("Table Example:"), "Should have 'Table Example:' in text");
    let table_metas: Vec<_> = metas.iter().filter(|m| m.is_table).collect();
    assert_eq!(
        table_metas.len(),
        3,
        "Should have 3 table row metas, got: {}",
        table_metas.len()
    );
}

#[test]
fn test_multiple_tables_with_captions() {
    let rtf_content = r#"{\rtf1\ansi
{\pard First Caption\par}
{\trowd\cellx3000\cellx6000
\pard\intbl A1\cell A2\cell\row
\pard\intbl B1\cell B2\cell\row
}
{\pard Second Caption\par}
{\trowd\cellx3000\cellx6000
\pard\intbl C1\cell C2\cell\row
\pard\intbl D1\cell D2\cell\row
}
}"#;
    let (text, tables, _, _metas, _) = extract_text_from_rtf(rtf_content, true);
    assert_eq!(tables.len(), 2, "Should have 2 tables, got: {}", tables.len());
    assert_eq!(tables[0].cells.len(), 2, "First table: 2 rows");
    assert_eq!(tables[1].cells.len(), 2, "Second table: 2 rows");
    assert!(text.contains("First Caption"), "Should have 'First Caption'");
    assert!(text.contains("Second Caption"), "Should have 'Second Caption'");
}

#[test]
fn test_listtext_ignorable_ordered_detection() {
    let rtf_content = r#"{\rtf1\ansi
\pard\ilvl0\ls1{\*\listtext 1.\tab}First item\par
\pard\ilvl0\ls1{\*\listtext 2.\tab}Second item\par
}"#;
    let (_text, _, _, metas, _) = extract_text_from_rtf(rtf_content, true);
    let ordered_items: Vec<_> = metas.iter().filter(|m| m.ordered && m.list_level.is_some()).collect();
    assert!(
        !ordered_items.is_empty(),
        "Should have ordered list items with \\* prefix, metas: {:?}",
        metas
    );
}

#[test]
fn should_render_adjacent_bold_runs_as_one_emphasis_span() {
    let rtf_content = r"{\rtf1\ansi{\b pre}{\b fix}}";
    let doc = RtfExtractor::build_internal_document(rtf_content, false);
    let rendered = crate::rendering::render_markdown(&doc);
    assert_eq!(rendered.trim(), "**prefix**");
}

#[test]
fn should_keep_adjacent_runs_with_different_formats_separate() {
    let doc = RtfExtractor::build_internal_document(r"{\rtf1\ansi{\b a}{\i b}}", false);
    assert_eq!(crate::rendering::render_markdown(&doc).trim(), "**a**_b_");
}

#[test]
fn should_keep_bold_runs_separated_by_whitespace_separate() {
    let doc = RtfExtractor::build_internal_document(r"{\rtf1\ansi{\b a} {\b b}}", false);
    assert_eq!(crate::rendering::render_markdown(&doc).trim(), "**a** **b**");
}

#[test]
fn should_render_footnote_as_unescaped_markdown_reference_and_definition() {
    let rtf_content = r"{\rtf1\ansi Text\chftn{\footnote\chftn Note}}";
    let doc = RtfExtractor::build_internal_document(rtf_content, false);
    let rendered = crate::rendering::render_markdown(&doc);
    assert_eq!(rendered.trim(), "Text[^1]\n\n[^1]:\n    Note");
}

#[test]
fn should_number_each_rtf_footnote_in_reading_order() {
    let rtf_content = r"{\rtf1\ansi One\chftn{\footnote\chftn First}\par Two\chftn{\footnote\chftn Second}}";
    let doc = RtfExtractor::build_internal_document(rtf_content, false);
    let rendered = crate::rendering::render_markdown(&doc);
    assert_eq!(
        rendered.trim(),
        "One[^1]\n\nTwo[^2]\n\n[^1]:\n    First\n\n[^2]:\n    Second"
    );
}

#[test]
fn should_render_footnote_as_plain_text_reference_and_definition() {
    let rtf_content = r"{\rtf1\ansi Text\chftn{\footnote\chftn Note}}";
    let doc = RtfExtractor::build_internal_document(rtf_content, true);
    let rendered = crate::rendering::render_plain(&doc);
    assert_eq!(rendered.trim(), "Text[^1]\n\n\n[^1]: Note");
}

#[test]
fn should_pair_footnote_reference_with_its_own_definition_when_an_earlier_note_is_empty() {
    let rtf_content = r"{\rtf1\ansi A\chftn{\footnote\chftn }B\chftn{\footnote\chftn Second}}";
    let doc = RtfExtractor::build_internal_document(rtf_content, false);
    let rendered = crate::rendering::render_markdown(&doc);
    assert_eq!(rendered.trim(), "AB[^1]\n\n[^1]:\n    Second");
}

#[test]
fn should_not_emit_a_footnote_reference_for_hidden_chftn() {
    // A note anchors to the last marker before it, so the hidden marker takes it only when kept.
    let rtf_content = r"{\rtf1\ansi A\chftn\par B{\v\chftn}{\footnote\chftn Note}}";
    for (include_hidden_text, expected) in [
        (false, "A[^1]\n\nB\n\n[^1]:\n    Note"),
        (true, "A\n\nB[^1]\n\n[^1]:\n    Note"),
    ] {
        let doc = RtfExtractor::build_internal_document_from_parts(
            extract_document_parts_from_rtf(rtf_content, false, include_hidden_text, true),
            &SecurityLimits::default(),
        );
        let rendered = crate::rendering::render_markdown(&doc);
        assert_eq!(rendered.trim(), expected, "include_hidden_text={include_hidden_text}");
    }
}

fn rtf_list_with_footnote(note_in_item: usize) -> String {
    let items = ["First", "Second", "Third"];
    let mut body = String::new();
    for (index, item) in items.iter().enumerate() {
        let note = if index == note_in_item {
            r"\chftn{\footnote\chftn Note}"
        } else {
            ""
        };
        body.push_str(&format!(
            "\\pard\\ilvl0\\ls1{{\\listtext {}.\\tab}}{item}{note}\\par\n",
            index + 1
        ));
    }
    format!("{{\\rtf1\\ansi\n{body}}}")
}

#[test]
fn should_attach_footnote_reference_to_its_list_item_in_every_format() {
    for (note_in_item, label) in [(1usize, "Second"), (2, "Third")] {
        let doc = RtfExtractor::build_internal_document(&rtf_list_with_footnote(note_in_item), false);
        let markdown = crate::rendering::render_markdown(&doc);
        assert!(markdown.contains("1. "), "markdown list: {markdown:?}");
        assert!(markdown.contains(&format!("{label}[^1]")), "markdown: {markdown:?}");
        let plain = crate::rendering::render_plain(&doc);
        assert!(plain.contains(&format!("{label}[^1]")), "plain: {plain:?}");
        let djot = crate::rendering::render_djot(&doc);
        assert!(djot.contains(&format!("{label}[^1]")), "djot: {djot:?}");
    }
}

#[test]
fn should_place_table_footnote_reference_after_the_table() {
    let rtf_content = concat!(
        r"{\rtf1\ansi Before\par",
        r"\trowd\cellx3000\cellx6000\pard\intbl A\chftn{\footnote\chftn Note}\cell B\cell\row",
        r"\pard After\par}"
    );
    let doc = RtfExtractor::build_internal_document(rtf_content, false);
    let kinds: Vec<_> = doc.elements.iter().map(|element| element.kind).collect();
    let table = kinds
        .iter()
        .position(|k| matches!(k, crate::types::internal::ElementKind::Table { .. }));
    let reference = kinds
        .iter()
        .position(|k| *k == crate::types::internal::ElementKind::FootnoteRef);
    assert!(table.is_some() && reference.is_some(), "{kinds:?}");
    assert!(reference > table, "{kinds:?}");
}

#[test]
fn should_derive_metadata_word_count_without_footnote_literals() {
    let rtf_content = r"{\rtf1\ansi One two\chftn{\footnote\chftn some long note body}}";
    let extractor = RtfExtractor::new();
    let result = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(extractor.extract_content(
            rtf_content.as_bytes(),
            "application/rtf",
            &crate::core::config::ExtractionConfig::default(),
        ))
        .unwrap();
    assert_eq!(
        result.metadata.additional.get("word_count"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        result.metadata.additional.get("character_count"),
        Some(&serde_json::json!(7))
    );
}

#[test]
fn should_keep_a_footnote_body_that_has_no_chftn_anchor() {
    let doc = RtfExtractor::build_internal_document(r"{\rtf1\ansi Text{\super *}{\footnote Note}}", false);
    let rendered = crate::rendering::render_markdown(&doc);
    assert!(rendered.contains("Note"), "{rendered:?}");
}

#[tokio::test]
async fn rtf_header_and_footer_text_renders_only_when_the_content_filter_includes_it() {
    use crate::core::config::{ContentFilterConfig, OutputFormat};
    let rtf = br"{\rtf1{\header Running header}{\footer Running footer}Body text}";
    for format in [OutputFormat::Markdown, OutputFormat::Plain] {
        for (headers, footers) in [(true, true), (true, false), (false, true), (false, false)] {
            let config = ExtractionConfig {
                content_filter: Some(ContentFilterConfig {
                    include_headers: headers,
                    include_footers: footers,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let doc = RtfExtractor::new()
                .extract_content(rtf, "application/rtf", &config)
                .await
                .unwrap();
            let content = crate::extraction::derive::derive_extraction_result(doc, false, format.clone()).content;
            assert!(content.contains("Body text"), "{content}");
            assert_eq!(content.contains("Running header"), headers, "{format:?} {content}");
            assert_eq!(content.contains("Running footer"), footers, "{format:?} {content}");
            if let Some(at) = content.find("Running header") {
                assert!(at > content.find("Body text").unwrap(), "{content}");
            }
        }
    }
}

#[tokio::test]
async fn rtf_header_and_footer_text_is_not_rendered_by_default() {
    use crate::core::config::OutputFormat;
    let rtf = br"{\rtf1{\header Running header}{\footer Running footer}Body text}";
    let doc = RtfExtractor::new()
        .extract_content(rtf, "application/rtf", &ExtractionConfig::default())
        .await
        .unwrap();
    let content = crate::extraction::derive::derive_extraction_result(doc, false, OutputFormat::Plain).content;
    assert!(content.contains("Body text"), "{content}");
    assert!(!content.contains("Running"), "{content}");
}

fn header_texts(rtf: &str) -> Vec<String> {
    extract_text_from_rtf(rtf, false).4.header_texts
}

#[test]
fn rtf_header_and_footer_keep_decoded_escapes_and_one_element_per_distinct_variant() {
    let rtf = r"{\rtf1{\headerl Caf\'e9\tab one}{\headerr Right \emdash two}{\footerl Same}{\footerr Same}{\footerf Same}Body}";
    let (_, _, _, _, formatting) = extract_text_from_rtf(rtf, false);
    assert_eq!(formatting.header_texts, vec!["Café\tone", "Right \u{2014}two"]);
    assert_eq!(formatting.footer_texts, vec!["Same"]);
}

#[test]
fn rtf_header_unicode_escape_skips_exactly_its_fallback() {
    for (rtf, expected) in [
        (r"{\rtf1{\header Caf\uc1\u233\'e9 x}Body}", "Café x"),
        (r"{\rtf1{\header Caf\uc2\u233\'e9\'e9 x}Body}", "Café x"),
        (r"{\rtf1{\header Caf\uc2\u233??x}Body}", "Caféx"),
        (r"{\rtf1{\header Caf\uc0\u233 x}Body}", "Caféx"),
        (r"{\rtf1{\header Caf\u233\par x}Body}", "Café\nx"),
    ] {
        assert_eq!(header_texts(rtf), vec![expected], "{rtf}");
    }
}

#[test]
fn rtf_header_table_layout_separates_cells_and_rows() {
    let rtf =
        r"{\rtf1{\header \trowd\cellx3000\cellx6000\cellx9000\intbl Acme\cell Confidential\cell Page 1\cell\row}Body}";
    assert_eq!(header_texts(rtf), vec!["Acme\tConfidential\tPage 1"]);
}

#[test]
fn rtf_header_collapses_repeated_spaces_and_drops_hidden_text() {
    let rtf = r"{\rtf1{\header One   two {\v secret}three}Body}";
    assert_eq!(header_texts(rtf), vec!["One two three"]);
}

#[test]
fn rtf_header_plain_restores_text_hidden_by_v() {
    let rtf = r"{\rtf1{\header \v secret\plain Visible}Body}";
    assert_eq!(header_texts(rtf), vec!["Visible"]);
}

#[test]
fn rtf_text_box_inside_a_header_stays_out_of_the_body() {
    let (text, ..) = extract_text_from_rtf(r"{\rtf1{\header {\shptxt Header box}}Body}", false);
    assert!(!text.contains("Header box"), "{text}");
    assert!(text.contains("Body"), "{text}");
}

#[cfg(async_native)]
#[tokio::test]
async fn extract_path_matches_extract_content() {
    let rtf = br"{\rtf1\ansi Hello {\b bold} World\par Second paragraph}";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("doc.rtf");
    std::fs::write(&path, rtf).unwrap();
    let extractor = RtfExtractor::new();
    let config = ExtractionConfig::default();

    let from_bytes = extractor
        .extract_content(rtf, "application/rtf", &config)
        .await
        .unwrap();
    let from_path = extractor.extract_path(&path, "application/rtf", &config).await.unwrap();

    let texts = |doc: &InternalDocument| {
        doc.elements
            .iter()
            .map(|e| (e.text.clone(), e.depth))
            .collect::<Vec<_>>()
    };
    assert!(!from_bytes.elements.is_empty());
    assert_eq!(texts(&from_bytes), texts(&from_path));
}

#[test]
fn should_keep_a_pipe_paragraph_that_precedes_a_table() {
    let rtf_content = concat!(
        r"{\rtf1\ansi a | b\'0ac | d\par",
        r"\trowd\cellx3000\cellx6000\pard\intbl A\cell B\cell\row",
        r"\pard After\par}"
    );

    let doc = RtfExtractor::build_internal_document(rtf_content, true);

    let elements: Vec<_> = doc
        .elements
        .iter()
        .map(|element| match element.kind {
            crate::types::internal::ElementKind::Table { .. } => "<table>",
            _ => element.text.as_str(),
        })
        .collect();
    assert_eq!(elements, vec!["a|b\nc|d", "<table>", "After"]);
    assert_eq!(doc.tables.len(), 1);
    assert_eq!(doc.tables[0].cells, vec![vec!["A".to_string(), "B".to_string()]]);
}

#[test]
fn should_examine_formatting_ranges_in_proportion_to_the_paragraph_count() {
    for paragraphs in [200usize, 400] {
        let rtf_content = format!("{{\\rtf1\\ansi {}}}", r"a {\b bold}\par ".repeat(paragraphs));
        RANGE_VISITS.with(|visits| visits.set(0));

        let doc = RtfExtractor::build_internal_document(&rtf_content, true);

        let annotations: usize = doc.elements.iter().map(|element| element.annotations.len()).sum();
        assert_eq!(annotations, paragraphs);
        let visits = RANGE_VISITS.with(std::cell::Cell::get);
        assert!(visits <= 4 * paragraphs, "{visits} visits for {paragraphs} paragraphs");
    }
}

async fn filtered_text(rtf: &[u8], include_hidden_text: bool, include_comments: bool) -> String {
    let config = ExtractionConfig {
        content_filter: Some(crate::core::config::ContentFilterConfig {
            include_hidden_text,
            include_comments,
            ..Default::default()
        }),
        ..Default::default()
    };
    let doc = RtfExtractor::new()
        .extract_content(rtf, "application/rtf", &config)
        .await
        .expect("valid RTF");
    crate::rendering::render_plain(&doc).trim().to_string()
}

#[tokio::test]
async fn should_follow_include_hidden_text_for_text_marked_hidden() {
    let rtf = br"{\rtf1\ansi Shown {\v secret }text}";

    assert_eq!(filtered_text(rtf, true, true).await, "Shown secret text");
    assert_eq!(filtered_text(rtf, false, true).await, "Shown text");
}

#[tokio::test]
async fn should_leave_index_and_contents_entries_out_of_the_body() {
    let rtf = br"{\rtf1\ansi Shown{\xe {\v indexed}} {\tc {\v listed}}text}";

    assert_eq!(filtered_text(rtf, true, true).await, "Shown text");
    assert_eq!(filtered_text(rtf, false, true).await, "Shown text");
}

#[tokio::test]
async fn should_follow_include_comments_for_annotations() {
    let rtf = br"{\rtf1\ansi Body{\annotation Reviewer note}}";

    assert_eq!(
        filtered_text(rtf, true, true).await,
        "Body\n\n[Comment 1]: Reviewer note"
    );
    assert_eq!(filtered_text(rtf, true, false).await, "Body");
}

#[tokio::test]
async fn should_publish_info_dates_only_when_they_name_a_day() {
    let rtf = br"{\rtf1{\info{\creatim\yr2024\mo3\dy5\hr10\min7}{\revtim\yr2024}}Body\par}";

    let document = RtfExtractor::new()
        .extract_content(rtf, "application/rtf", &ExtractionConfig::default())
        .await
        .expect("extraction should succeed");

    assert_eq!(document.metadata.created_at.as_deref(), Some("2024-03-05T10:07:00Z"));
    assert_eq!(document.metadata.modified_at, None);
    assert_eq!(
        document
            .metadata
            .additional
            .get("source_modified_date")
            .and_then(|value| value.as_str()),
        Some("2024")
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
#[tokio::test]
async fn should_classify_images_under_the_configured_limits() {
    use crate::extractors::markdown_utils::classification_fixture;
    use crate::plugins::InternalDocumentExtractor;
    use crate::types::ImageKind;

    let hex: String = classification_fixture::png()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let rtf = format!(r"{{\rtf1{{\pict\pngblip {hex}}}}}");

    for (limits, expected) in [
        (ExtractionConfig::default(), (ImageKind::Chart, 0.60)),
        (
            classification_fixture::limits_refusing_the_image(),
            (ImageKind::Unknown, 0.0),
        ),
    ] {
        let config = ExtractionConfig {
            images: Some(crate::core::config::ImageExtractionConfig::default()),
            use_cache: false,
            ..limits
        };
        let document = RtfExtractor::new()
            .extract_content(rtf.as_bytes(), "application/rtf", &config)
            .await
            .expect("extraction should succeed");

        let kinds: Vec<_> = document
            .images
            .iter()
            .map(|image| (image.image_kind, image.kind_confidence))
            .collect();
        assert_eq!(kinds, [(Some(expected.0), Some(expected.1))]);
    }
}
