use super::*;
use crate::extractors::security::SecurityLimits;
use crate::types::internal::ElementKind;

fn parse(source: &str) -> InternalDocument {
    let normalized = normalize_line_endings(source);
    AsciiDocParser::new(&normalized).parse().document
}

/// The LaTeX of every formula element, in document order.
fn formulas(source: &str) -> Vec<String> {
    parse(source)
        .elements
        .iter()
        .filter(|e| matches!(e.kind, ElementKind::Formula))
        .map(|e| e.text.clone())
        .collect()
}

/// The text of every paragraph, in document order.
fn paragraphs(source: &str) -> Vec<String> {
    parse(source)
        .elements
        .iter()
        .filter(|e| matches!(e.kind, ElementKind::Paragraph))
        .map(|e| e.text.clone())
        .collect()
}

#[test]
fn should_emit_a_latexmath_block_as_a_formula() {
    let source = "[latexmath]\n++++\n\\int_0^1 x\\,dx = \\frac{1}{2}\n++++\n";
    assert_eq!(formulas(source), vec!["\\int_0^1 x\\,dx = \\frac{1}{2}"]);
}

/// A `stem` block is AsciiMath unless the document says otherwise, so it
/// converts rather than passing through.
#[cfg(feature = "office")]
#[test]
fn should_convert_a_stem_block_from_asciimath() {
    let source = "[stem]\n++++\nsqrt(4) = 2\n++++\n";
    assert_eq!(formulas(source), vec!["\\sqrt{4}=2"]);
}

/// An `[asciimath]` block names its notation, whatever `:stem:` says.
#[cfg(feature = "office")]
#[test]
fn should_convert_an_asciimath_block_whatever_the_stem_attribute_says() {
    let source = "= Doc\n:stem: latexmath\n\n[asciimath]\n++++\nsqrt(4) = 2\n++++\n";
    assert_eq!(formulas(source), vec!["\\sqrt{4}=2"]);
}

#[cfg(feature = "office")]
#[test]
fn asciimath_that_does_not_convert_keeps_its_source_and_warns() {
    let read = |limits: SecurityLimits, cancelled: bool| {
        let token = crate::cancellation::CancellationToken::default();
        if cancelled {
            token.cancel();
        }
        let budget = SecurityBudget::from_limits(&limits).with_cancel(Some(&token));
        let mut parser = AsciiDocParser::with_security_budget("", budget);
        let latex = parser.math_to_latex("sqrt(4) = 2", MathNotation::AsciiMath);
        (latex.expect("the equation is kept"), parser.warnings.len())
    };
    let source = ("sqrt(4) = 2".to_string(), 1);
    let tight = SecurityLimits {
        max_content_size: 1,
        ..Default::default()
    };
    assert_eq!(read(tight, false), source);
    assert_eq!(read(SecurityLimits::default(), true), source);

    let (converted, warnings) = read(SecurityLimits::default(), false);
    assert!(converted.contains("\\sqrt"), "{converted}");
    assert_eq!(warnings, 0);
}

/// Without the feature that provides the converter, an AsciiMath block keeps
/// its own notation rather than losing the mathematics.
#[cfg(not(feature = "office"))]
#[test]
fn should_keep_asciimath_source_when_the_converter_is_absent() {
    let source = "[asciimath]\n++++\nsqrt(4) = 2\n++++\n";
    assert_eq!(formulas(source), vec!["sqrt(4) = 2"]);
}

/// `:stem: latexmath` makes `stem` mean LaTeX, which passes through.
#[test]
fn should_treat_a_stem_block_as_latex_when_the_document_says_so() {
    let source = "= Doc\n:stem: latexmath\n\n[stem]\n++++\n\\alpha + \\beta\n++++\n";
    assert_eq!(formulas(source), vec!["\\alpha + \\beta"]);
}

/// A passthrough block with no math attribute is not math.
#[test]
fn should_leave_a_plain_passthrough_block_alone() {
    let source = "++++\n<hr/>\n++++\n";
    assert!(formulas(source).is_empty());
}

/// Inline math stays in the sentence, as it does for markdown, but reaches
/// the text as delimited LaTeX rather than as the raw macro.
#[test]
fn should_render_inline_math_macros_as_delimited_latex() {
    let source = "The value latexmath:[E = mc^2] holds.\n";
    assert_eq!(paragraphs(source), vec!["The value $E = mc^2$ holds."]);
    assert!(formulas(source).is_empty());
}

#[cfg(feature = "office")]
#[test]
fn should_convert_an_inline_stem_macro_from_asciimath() {
    let source = "Take stem:[sqrt(4)] as given.\n";
    assert_eq!(paragraphs(source), vec!["Take $\\sqrt{4}$ as given."]);
}

/// Macro content may hold brackets of its own.
#[test]
fn should_read_a_math_macro_containing_brackets() {
    let parsed = parse_math_macro("latexmath:[a[i] + b]rest", MathNotation::AsciiMath);
    let (consumed, source, notation) = parsed.expect("macro parses");
    assert_eq!(source, "a[i] + b");
    assert_eq!(notation, MathNotation::Latex);
    assert_eq!(&"latexmath:[a[i] + b]rest"[consumed..], "rest");
}

#[test]
fn should_map_equals_runs_to_section_levels() {
    assert_eq!(section_level("= Title"), Some(1));
    assert_eq!(section_level("=== Deep"), Some(3));
    assert_eq!(section_level("======= Too deep"), None);
    assert_eq!(section_level("=="), None);
    assert_eq!(section_level("no heading"), None);
}

#[test]
fn should_detect_list_markers_with_depth() {
    assert_eq!(list_marker("* one"), Some((1, false)));
    assert_eq!(list_marker("*** three"), Some((3, false)));
    assert_eq!(list_marker("- dash"), Some((1, false)));
    assert_eq!(list_marker(". first"), Some((1, true)));
    assert_eq!(list_marker(".. second"), Some((2, true)));
    assert_eq!(list_marker(".Block title"), None);
    assert_eq!(list_marker("1. first"), None);
    assert_eq!(block_list_marker("* one"), Some((1, false)));
    assert_eq!(block_list_marker("1. first"), Some((1, true)));
    assert_eq!(block_list_marker("10. tenth"), Some((1, true)));
    assert_eq!(block_list_marker("1.5 GHz"), None);
    assert_eq!(block_list_marker("2024."), None);
}

#[test]
fn should_read_explicitly_numbered_items_as_an_ordered_list() {
    let doc = parse("1. first\n2. second\n");
    let items: Vec<_> = doc
        .elements
        .iter()
        .filter(|e| e.kind == ElementKind::ListItem { ordered: true })
        .map(|e| e.text.as_str())
        .collect();
    assert_eq!(items, ["first", "second"]);
}

/// The plain and markdown renderings of `source`.
fn rendered(source: &str) -> (String, String) {
    let doc = parse(source);
    (
        crate::rendering::render_plain(&doc),
        crate::rendering::render_markdown(&doc),
    )
}

#[test]
fn should_keep_the_source_number_of_a_list_that_does_not_start_at_one() {
    let (plain, markdown) = rendered("3. third\n4. fourth\n");
    assert_eq!(plain.trim_end(), "3. third\n4. fourth");
    assert_eq!(markdown.trim_end(), "3. third\n4. fourth");
}

#[test]
fn should_keep_the_date_that_starts_a_line_of_prose() {
    let source = "14. März 2024 begann die Sitzung.\n";
    let (plain, markdown) = rendered(source);
    assert_eq!(plain.trim_end(), source.trim_end());
    assert_eq!(markdown.trim_end(), source.trim_end());
}

/// A wrapped line that starts with a year continues an item outside a numbered list.
#[test]
fn should_not_split_an_unnumbered_item_at_a_numbered_line() {
    for marker in ["*", "-", "."] {
        let source = format!("{marker} The company was founded in\n2024. It grew.\n");
        let (plain, markdown) = rendered(&source);
        assert_eq!(
            plain.trim_end(),
            "The company was founded in 2024. It grew.",
            "{marker}"
        );
        assert!(
            markdown
                .trim_end()
                .ends_with(" The company was founded in 2024. It grew."),
            "{marker}: {markdown:?}"
        );
    }
}

#[test]
fn should_keep_the_number_of_a_wrapped_line_inside_a_numbered_list() {
    let (plain, markdown) = rendered("1. The company was founded in\n2024. It grew.\n");
    assert_eq!(plain.trim_end(), "1. The company was founded in\n2024. It grew.");
    assert!(markdown.contains("2024. It grew."), "{markdown:?}");
}

#[test]
fn should_not_renumber_an_item_after_a_nested_bullet() {
    for source in ["1. a\n* detail\n2. b\n", "1. a\n\n* detail\n\n2. b\n"] {
        let (plain, markdown) = rendered(source);
        assert_eq!(plain.trim_end(), "1. a\ndetail\n2. b", "{source:?}");
        assert!(markdown.contains("1. a\n"), "{source:?}: {markdown:?}");
        assert!(markdown.contains("- detail\n"), "{source:?}: {markdown:?}");
        assert!(markdown.trim_end().ends_with("\n2. b"), "{source:?}: {markdown:?}");
    }
}

#[test]
fn should_not_interrupt_a_paragraph_at_a_numbered_line() {
    for input in ["foo\n2024. bar\n", "Founded in\n2024. Then more text.\n"] {
        let doc = parse(input);
        assert_eq!(doc.elements.len(), 1, "{input:?}");
        assert_eq!(doc.elements[0].kind, ElementKind::Paragraph, "{input:?}");
    }
    assert_eq!(parse("foo\n2024. bar\n").elements[0].text, "foo 2024. bar");
}

#[test]
fn should_count_columns_from_cols_spec() {
    assert_eq!(count_columns(">,<,^,"), 4);
    assert_eq!(count_columns("3*"), 3);
    assert_eq!(count_columns("^20%,<17%,>20%,<43%"), 4);
    assert_eq!(count_columns("3"), 3);
    assert_eq!(count_columns("1"), 1);
    assert_eq!(count_columns("1;2;1"), 3);
    assert_eq!(count_columns(&format!("{}*;1", usize::MAX)), usize::MAX);
    assert_eq!(count_columns(&format!("{}*,{}*", usize::MAX, usize::MAX)), usize::MAX);
}

#[test]
fn should_read_a_single_number_cols_spec_as_the_column_count() {
    for spec in ["[cols=3]", "[cols=\"3\"]", "[cols=\"1;2;1\"]"] {
        let doc = parse(&format!("{spec}\n|===\n|a\n|b\n|c\n|d\n|e\n|f\n|===\n"));
        assert_eq!(
            doc.tables[0].cells,
            vec![vec!["a", "b", "c"], vec!["d", "e", "f"]],
            "{spec}"
        );
    }
}

#[test]
fn should_push_document_title_and_headings() {
    let doc = parse("= Doc Title\n\n== Section One\n\nBody text.\n");
    assert_eq!(doc.elements[0].kind, ElementKind::Title);
    assert_eq!(doc.elements[0].text, "Doc Title");
    assert_eq!(doc.elements[1].kind, ElementKind::Heading { level: 2 });
    assert_eq!(doc.elements[1].text, "Section One");
    assert_eq!(doc.elements[2].kind, ElementKind::Paragraph);
    assert_eq!(doc.elements[2].text, "Body text.");
}

#[test]
fn should_extract_source_block_language() {
    let doc = parse("[source,rust]\n----\nfn main() {}\n----\n");
    let code = doc.elements.iter().find(|e| e.kind == ElementKind::Code).expect("code");
    assert_eq!(code.text, "fn main() {}");
    assert_eq!(
        code.attributes
            .as_ref()
            .and_then(|a| a.get("language"))
            .map(String::as_str),
        Some("rust")
    );
}

#[test]
fn should_not_panic_on_unterminated_block() {
    let doc = parse("[source,rust]\n----\nfn main() {}\n");
    assert_eq!(doc.processing_warnings.len(), 1);
    assert!(doc.elements.iter().any(|e| e.kind == ElementKind::Code));
}

/// Warnings emitted for a lossy decode specifically, identified by message content
/// since `"asciidoc"` is also the source of unrelated structural warnings (e.g. an
/// unterminated block).
fn decode_warnings(doc: &InternalDocument) -> Vec<String> {
    doc.processing_warnings
        .iter()
        .filter(|w| w.message.contains("not valid UTF-8"))
        .map(|w| w.message.to_string())
        .collect()
}

/// #395: invalid UTF-8 bytes must be reported via `processing_warnings`, not just
/// silently replaced -- `decode_with_provenance` captures the loss at decode time
/// so it survives regardless of the `quality` feature's downstream mojibake cleanup.
///
/// Deliberately not run under `quality`: there chardetng resolves these bytes to a
/// single-byte encoding that maps all of 0x00-0xFF, so nothing is *replaced* -- see
/// the identical note on `extractors::text::should_warn_when_text_source_is_not_valid_utf8`.
#[cfg(not(feature = "quality"))]
#[tokio::test]
async fn should_warn_when_asciidoc_source_is_not_valid_utf8() {
    let extractor = AsciiDocExtractor::new();
    let config = ExtractionConfig::default();
    let content: &[u8] = &[b'A', 0xFF, 0xFE, b'B'];

    let result = extractor
        .extract_content(content, "text/asciidoc", &config)
        .await
        .expect("extraction of invalid UTF-8 must still succeed");

    let warnings = decode_warnings(&result);
    assert_eq!(
        warnings.len(),
        1,
        "expected exactly one decode warning, got {warnings:?}"
    );
    assert!(
        warnings[0].contains("replacement character"),
        "warning must describe the lossy decode, got {warnings:?}"
    );
}

/// A valid UTF-8 document must not produce a lossy-decode warning.
#[tokio::test]
async fn valid_utf8_asciidoc_source_produces_zero_decode_warnings() {
    let extractor = AsciiDocExtractor::new();
    let config = ExtractionConfig::default();
    let content = "= Title\n\nBody text.\n".as_bytes();

    let result = extractor
        .extract_content(content, "text/asciidoc", &config)
        .await
        .expect("extraction should succeed");

    assert!(
        decode_warnings(&result).is_empty(),
        "valid UTF-8 must not warn about a lossy decode, got {:?}",
        decode_warnings(&result)
    );
}

#[test]
fn should_read_cross_references_as_their_text() {
    assert_eq!(
        paragraphs(
            "See <<install,the install guide>>, <<setup>> and xref:faq[the FAQ].\n\nShift: a << b >> c, x <<y and bypass:[z]."
        ),
        [
            "See the install guide, setup and the FAQ.",
            "Shift: a << b >> c, x <<y and bypass:[z]."
        ]
    );
}

#[test]
fn should_keep_passthrough_text_and_escaped_markup_literal() {
    assert_eq!(
        paragraphs(":name: value\n\nRaw pass:[<b>x</b>] and +++<i>y</i>+++, \\*not bold* and \\{name} but {name}."),
        ["Raw <b>x</b> and <i>y</i>, *not bold* and {name} but value."]
    );
}

#[test]
fn should_end_a_line_with_a_hard_break_at_a_trailing_plus() {
    assert_eq!(
        paragraphs("First line +\nsecond line\nstill second +\nthird\n\nC++ stays."),
        ["First line\nsecond line still second\nthird", "C++ stays."]
    );
}

#[test]
fn should_keep_attribute_references_in_a_passthrough_unless_it_asks_for_them() {
    assert_eq!(
        paragraphs(":name: value\n\npass:[{name}] and +++{name}+++ but {name} and pass:a[{name}]."),
        ["{name} and {name} but value and value."]
    );
}

#[test]
fn should_drop_the_backslash_of_an_escaped_reference_without_any_attributes() {
    assert_eq!(paragraphs("Literal \\{name}."), ["Literal {name}."]);
}

#[test]
fn should_leave_unterminated_references_as_written() {
    assert_eq!(
        paragraphs("<<a <<b,the text>> <<c and xref:x[y xref:z[w] and pass:[p pass:[q]."),
        ["<<a the text <<c and y xref:z[w and p pass:[q."]
    );
}

#[test]
fn should_read_many_unterminated_openers_in_linear_time() {
    // Missing closing delimiters must not trigger a suffix scan for every opener. ~keep
    let source = "<<a xref:b[ pass:[ ".repeat(20_000);
    let text = paragraphs(&source).concat();
    assert_eq!(text, source.trim_end());
}

#[test]
fn should_preserve_literal_macro_names_inside_passthroughs() {
    for (source, expected) in [
        ("pass:[text pass:word]", "text pass:word"),
        ("pass:q[text pass:word]", "text pass:word"),
        ("pass:[text pass:q,word]", "text pass:q,word"),
        ("pass:[text pass:[word]]", "text pass:[word]"),
        (":name: value\n\npass:[text pass:word {name}]", "text pass:word {name}"),
        (":name: value\n\npass:a[text pass:word {name}]", "text pass:word value"),
    ] {
        assert_eq!(paragraphs(source), [expected]);
    }
}

#[test]
fn should_preserve_literal_macro_names_inside_cross_reference_labels() {
    for (source, expected) in [
        ("xref:id[text xref:word]", "text xref:word"),
        ("xref:id[text xref:part:word]", "text xref:part:word"),
        ("xref:chapter:section[text xref:word]", "text xref:word"),
        ("xref:id[label xref:other[inside]]", "label xref:other[inside]"),
        ("<<id,label <<literal>>", "label <<literal"),
    ] {
        assert_eq!(paragraphs(source), [expected]);
    }
}

#[test]
fn should_preserve_repeated_invalid_targets_with_a_late_closing_delimiter() {
    for (prefix, opening, closing) in [
        ("", "<<bad ", ">>"),
        ("", "<<,", ">>"),
        ("", "xref:[", "]"),
        ("", "xref:(", "]"),
        ("", "xref:(", "] ["),
        ("[x] ", "xref:(", "] ["),
    ] {
        let source = format!("{prefix}{}{closing}", opening.repeat(20_000));
        assert_eq!(paragraphs(&source), [source]);
    }
}

#[test]
fn should_not_emit_page_and_thematic_breaks_as_text() {
    let doc = parse("Before.\n\n<<<\n\nMiddle.\n\n'''\n\nAfter.\n");
    let paragraphs: Vec<_> = doc
        .elements
        .iter()
        .filter(|e| e.kind == ElementKind::Paragraph)
        .map(|e| e.text.as_str())
        .collect();
    assert_eq!(paragraphs, ["Before.", "Middle.", "After."]);
    assert_eq!(
        doc.elements.iter().filter(|e| e.kind == ElementKind::PageBreak).count(),
        1
    );
}

#[test]
fn should_read_longer_break_lines_as_breaks() {
    let doc = parse("Before.\n\n<<<<\n\n''''\n\nAfter.\n");
    let kinds: Vec<_> = doc.elements.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [ElementKind::Paragraph, ElementKind::PageBreak, ElementKind::Paragraph]
    );
}

#[test]
fn should_keep_a_break_line_inside_a_paragraph_or_list_item_as_text() {
    for (input, expected) in [
        ("Before.\n<<<\nAfter.\n", "Before. <<< After."),
        ("Before.\n'''\nAfter.\n", "Before. ''' After."),
        ("* item\n<<<\n", "item <<<"),
        ("* item\n'''\n", "item '''"),
    ] {
        let doc = parse(input);
        let texts: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Paragraph | ElementKind::ListItem { .. }))
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(texts, [expected], "{input:?}");
        assert!(
            doc.elements.iter().all(|e| e.kind != ElementKind::PageBreak),
            "{input:?}"
        );
    }
}

#[test]
fn should_not_carry_block_attributes_or_titles_across_a_break() {
    for brk in ["<<<", "'''"] {
        let doc = parse(&format!("[cols=2]\n{brk}\n\n|===\n|A |B |C |D\n|===\n"));
        assert_eq!(doc.tables[0].cells, vec![vec!["A", "B", "C", "D"]], "{brk}");

        let doc = parse(&format!(".Totals\n{brk}\n\n|===\n|A |B\n|===\n"));
        let table = doc
            .elements
            .iter()
            .find(|e| matches!(e.kind, ElementKind::Table { .. }))
            .expect("table");
        assert_eq!(table.attributes.as_ref().and_then(|a| a.get("title")), None, "{brk}");
    }
}

#[test]
fn should_keep_an_escaped_pipe_inside_a_table_cell() {
    let doc = parse("|===\n|a \\| b |c\n|`x \\| y` |d\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["a | b", "c"], vec!["x | y", "d"]]);
}

/// A row line may open with a cell specifier (`3+|`, `h|`, `a|`) instead of a bare `|`.
/// Such a line starts new cells; it is not more text for the previous cell.
#[test]
fn should_start_cells_at_a_row_line_that_opens_with_a_cell_specifier() {
    let doc = parse(
        "[cols=\"1,1,1\"]\n|===\n|Model |CPU |RAM\n\n|Basic |2 cores |4 GB\n\
         |Pro |8 cores |32 GB\n3+|Prices include VAT\nh|Max |64 cores |1 TB\n|===\n",
    );
    assert_eq!(
        doc.tables[0].cells,
        vec![
            vec!["Model", "CPU", "RAM"],
            vec!["Basic", "2 cores", "4 GB"],
            vec!["Pro", "8 cores", "32 GB"],
            vec!["Prices include VAT", "", ""],
            vec!["Max", "64 cores", "1 TB"],
        ]
    );
}

/// A specifier before a `|` mid-line belongs to the next cell, and the positions a
/// column or row span covers stay empty so later cells keep their columns.
#[test]
fn should_keep_columns_aligned_across_column_and_row_spans() {
    let doc = parse("|===\n|Region |Q1 |Q2\n\n.2+|North |10 |11\n|12 |13\n|South 2+|n/a\n|===\n");
    assert_eq!(
        doc.tables[0].cells,
        vec![
            vec!["Region", "Q1", "Q2"],
            vec!["North", "10", "11"],
            vec!["", "12", "13"],
            vec!["South", "n/a", ""],
        ]
    );

    let doc = parse("[cols=2]\n|===\n2*|same\n|a |b\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["same", "same"], vec!["a", "b"]]);

    // A row span that runs past the last row adds no empty rows.
    let doc = parse("|===\n|a\n.3+|b\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["a"], vec!["b"]]);
}

/// The last row keeps the positions a row span from above still covers.
#[test]
fn should_pad_final_row_covered_by_a_row_span() {
    let doc = parse("[cols=3]\n|===\n|a |b .2+|c\n|d |e\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["a", "b", "c"], vec!["d", "e", ""]]);
}

/// Continuation text lengthens the last cell of the first row before its width is inferred.
#[test]
fn should_infer_width_after_continuation_text_is_appended() {
    let doc = AsciiDocParser::with_table_span_budget("|===\n3*|x\nlong\n|y\n|z\n|===\n", 4)
        .parse()
        .document;
    // Three source cells leave one extra position for the repeated first cell.
    assert_eq!(doc.tables[0].cells, vec![vec!["x long", "x long"], vec!["y", "z"]]);
    assert_eq!(doc.processing_warnings.len(), 1);
}

/// A span the budget rejects is rejected by width inference and layout alike.
#[test]
fn should_reject_an_oversized_span_consistently_in_inference_and_layout() {
    let doc = parse("|===\n100002+|x |y\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["x", "y"]]);
}

/// A row span past the last row leaves its budget for later tables.
#[test]
fn should_not_charge_budget_for_row_span_rows_past_the_table_end() {
    let doc = AsciiDocParser::with_table_span_budget("|===\n.5+|a\n|===\n\n|===\n2+|b |c\n|===\n", 5)
        .parse()
        .document;
    assert_eq!(doc.tables[0].cells, vec![vec!["a"]]);
    assert_eq!(doc.tables[1].cells, vec![vec!["b", "", "c"]]);
    assert!(doc.processing_warnings.is_empty(), "{:?}", doc.processing_warnings);
}

#[test]
fn should_keep_an_escaped_pipe_beside_a_cell_specifier() {
    let doc = parse("|===\n|a\\|b 2+|c\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["a|b", "c", ""]]);
}

#[test]
fn should_take_the_width_from_a_column_span_header_without_cols() {
    let doc = parse("|===\n2+|Title\n|a |b\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["Title", ""], vec!["a", "b"]]);
}

#[test]
fn should_read_a_specifier_after_an_empty_cell() {
    let doc = parse("|===\n| 2+|x\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["", "x", ""]]);
}

/// A non-breaking space is cell text, not the separator before a specifier.
#[test]
fn should_split_a_cell_specifier_on_space_and_tab_only() {
    let doc = parse("|===\n|a\u{a0}2+|b\n|c\t2+|d\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["a\u{a0}2+", "b"], vec!["c", "d"]]);
}

/// Cell text that merely ends in something specifier-like stays text: a specifier must
/// follow whitespace, touch the `|`, use valid alignment tokens, and end with a known style letter.
#[test]
fn should_keep_cell_text_that_only_looks_like_a_cell_specifier() {
    let doc = parse("|===\n|Plan a |Size 3\n|x2+|y\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["Plan a", "Size 3"], vec!["x2+", "y"]]);

    // Guard on the last cell of a line: a trailing style letter with no following `|` stays text.
    let doc = parse("|===\n|Plan a\n|Next\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["Plan a"], vec!["Next"]]);

    // Unknown style letter is rejected: not a specifier at line start or mid-line.
    let doc = parse("|===\n|Label z|value\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["Label z", "value"]]);
    let doc = parse("|===\n|first\nz|continuation\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["first z|continuation"]]);

    // Valid alignments (`^`, `.>`, `<.>`) are recognised as specifiers; malformed ones are rejected.
    let doc = parse("|===\n^|centered .>|bottom-right <.>h|both\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["centered", "bottom-right", "both"]]);
    for bad in [".", "<<", ".>.", ".>>"] {
        let doc = parse(&format!("|===\n|first\n{bad}|tail\n|===\n"));
        assert_eq!(
            doc.tables[0].cells,
            vec![vec![format!("first {bad}|tail")]],
            "invalid alignment {bad:?} should not start a row"
        );
    }
}

/// An oversized first-row span falls back to width 1 so later cells stay in separate rows
/// and emits a processing warning.
#[test]
fn should_bound_the_grid_a_huge_cell_span_asks_for() {
    let doc = parse("|===\n100002+|x\n|y\n|z\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["x"], vec!["y"], vec!["z"]]);
    assert!(
        doc.processing_warnings
            .iter()
            .any(|w| w.source == "asciidoc" && w.message.contains("security_limits.max_table_cells")),
        "expected span budget warning, got {:?}",
        doc.processing_warnings
    );

    for spec in ["999999999999+", ".999999999999+", "999999999999*", "1000.1000+"] {
        let doc = AsciiDocParser::with_table_span_budget(&format!("|===\n{spec}|x\n|y\n|===\n"), 6)
            .parse()
            .document;
        let cells: usize = doc.tables[0].cells.iter().map(Vec::len).sum();
        assert!(cells <= 8, "{spec}: {cells} cells");
        assert!(doc.tables[0].cells.concat().contains(&"y".to_string()), "{spec}");
        assert!(!doc.processing_warnings.is_empty(), "{spec}: expected warning");
    }
}

/// Two spans in the same table share the configured budget; once spent, later spans fall back to 1x1.
#[test]
fn should_enforce_cumulative_span_budget_across_spans_and_tables() {
    // Budget 10: six source cells leave 4; `3+|a` spends 2 (remaining 2), then `4+|b` needs 3
    // > 2 so it falls back to 1x1.
    let doc = AsciiDocParser::with_table_span_budget("[cols=4]\n|===\n3+|a |end\n4+|b |c |d |e\n|===\n", 10)
        .parse()
        .document;
    assert_eq!(
        doc.tables[0].cells,
        vec![vec!["a", "", "", "end"], vec!["b", "c", "d", "e"]]
    );
    assert_eq!(doc.processing_warnings.len(), 1);

    // Document-wide budget: table 1 spends all 4 via `3*|x` (2 extra copies * cost 2 = 4),
    // leaving 0 for table 2 so its `3*|y` stays a single cell.
    let doc = AsciiDocParser::with_table_span_budget("|===\n3*|x\n|===\n\n|===\n3*|y\n|===\n", 4)
        .parse()
        .document;
    assert_eq!(doc.tables[0].cells, vec![vec!["x", "x", "x"]]);
    assert_eq!(doc.tables[1].cells, vec![vec!["y"]]);
    assert_eq!(doc.processing_warnings.len(), 1);
}

/// `AsciiDocExtractor::extract_content` passes `config.security_limits.max_table_cells`
/// to the document-wide span/duplication budget.
#[tokio::test]
async fn should_use_configured_max_table_cells_for_asciidoc_spans() {
    let config = ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_table_cells: 4,
            ..Default::default()
        }),
        ..Default::default()
    };

    let input = b"|===\n3*|x\n|===\n\n|===\n3*|y\n|===\n";
    let doc = AsciiDocExtractor::new()
        .extract_content(input, "text/asciidoc", &config)
        .await
        .expect("extract");
    assert_eq!(doc.tables[0].cells, vec![vec!["x", "x", "x"]]);
    assert_eq!(doc.tables[1].cells, vec![vec!["y"]]);
    assert!(
        doc.processing_warnings
            .iter()
            .any(|w| w.source == "asciidoc" && w.message.contains("security_limits.max_table_cells"))
    );
}

/// The shared document table-cell counter charges source cells too, so a table stops at
/// `max_table_cells` and warns instead of bypassing the limit.
#[test]
fn should_stop_a_table_at_the_shared_max_table_cells_limit() {
    let doc = AsciiDocParser::with_table_span_budget(
        "[cols=3]\n|===\n|a1 |b1 |c1\n|a2 |b2 |c2\n|a3 |b3 |c3\n|a4 |b4 |c4\n3*|tail\n|===\n",
        10,
    )
    .parse()
    .document;
    assert_eq!(
        doc.tables[0].cells,
        vec![vec!["a1", "b1", "c1"], vec!["a2", "b2", "c2"], vec!["a3", "b3", "c3"],]
    );
    assert_eq!(doc.processing_warnings.len(), 1);
    assert!(
        doc.processing_warnings[0].source == "asciidoc"
            && doc.processing_warnings[0]
                .message
                .contains("security_limits.max_table_cells"),
        "{:?}",
        doc.processing_warnings
    );
}

#[tokio::test]
async fn should_stop_a_table_that_exceeds_the_configured_max_table_cells() {
    let config = ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_table_cells: 7,
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = b"[cols=3]\n|===\n|a1 |b1 |c1\n|a2 |b2 |c2\n|a3 |b3 |c3\n|===\n";
    let doc = AsciiDocExtractor::new()
        .extract_content(input, "text/asciidoc", &config)
        .await
        .expect("extract");
    assert_eq!(
        doc.tables[0].cells,
        vec![vec!["a1", "b1", "c1"], vec!["a2", "b2", "c2"]]
    );
    assert!(
        doc.processing_warnings
            .iter()
            .any(|w| w.source == "asciidoc" && w.message.contains("security_limits.max_table_cells")),
        "{:?}",
        doc.processing_warnings
    );
}

/// The first-row inference sees the remaining shared budget after earlier tables spent it,
/// not the full configured limit.
#[test]
fn should_infer_first_row_width_from_the_remaining_budget() {
    let doc = AsciiDocParser::with_table_span_budget("[cols=1]\n|===\n|a\n|b\n|===\n\n|===\n3*|x\n|y\n|===\n", 4)
        .parse()
        .document;
    assert_eq!(doc.tables.len(), 2);
    assert_eq!(doc.tables[0].cells, vec![vec!["a"], vec!["b"]]);
    assert_eq!(doc.tables[1].cells, vec![vec!["x"], vec!["y"]]);
    assert_eq!(doc.processing_warnings.len(), 1);
}

/// First-row inference charges each span against its budget, so two spans only fit when
/// together they stay within the remaining cells.
#[test]
fn should_charge_a_span_during_first_row_inference() {
    let doc = AsciiDocParser::with_table_span_budget("|===\n3+|a 3+|b\n|x |y |z |w |v |u\n|===\n", 10)
        .parse()
        .document;
    assert_eq!(
        doc.tables[0].cells,
        vec![vec!["a", "", "", "b"], vec!["x", "y", "z", "w"], vec!["v", "u"],]
    );
    assert_eq!(doc.processing_warnings.len(), 1);
}

/// Dropped spans in two tables emit one warning per document.
#[test]
fn should_warn_once_when_two_tables_drop_a_span() {
    let doc =
        AsciiDocParser::with_table_span_budget("[cols=4]\n|===\n4+|a 4+|b\n|===\n\n[cols=2]\n|===\n3+|x\n|===\n", 6)
            .parse()
            .document;
    assert_eq!(doc.tables[0].cells, vec![vec!["a", "", "", ""], vec!["b"]]);
    assert_eq!(doc.tables[1].cells, vec![vec!["x"]]);
    assert_eq!(doc.processing_warnings.len(), 1);
}

/// `v` is a valid cell style letter (verse).
#[test]
fn should_accept_the_verse_style_letter_in_a_cell_specifier() {
    let doc = parse("|===\nv|verse h|header\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["verse", "header"]]);
}

/// A second dot after the vertical alignment separator is malformed and stays cell text.
#[test]
fn should_reject_a_vertical_alignment_with_a_second_dot() {
    let doc = parse("|===\n|first\n>..|second\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["first >..|second"]]);
}

/// A repeat factor with no digits (`*|`) is not a cell specifier and stays cell text.
#[test]
fn should_reject_an_empty_repeat_factor() {
    let doc = parse("|===\n|first\n*|second\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["first *|second"]]);
}

/// A repeat factor with a non-digit character (`x*|`) is not a cell specifier and stays cell text.
#[test]
fn should_reject_a_non_numeric_repeat_factor() {
    let doc = parse("|===\n|first\nx*|second\n|===\n");
    assert_eq!(doc.tables[0].cells, vec![vec!["first x*|second"]]);
}

#[test]
fn should_report_a_header_row_only_when_the_source_declares_one() {
    let has_header = |source: &str| parse(source).tables[0].has_header;

    assert!(has_header("[%header]\n|===\n|a |b\n|1 |2\n|===\n"));
    assert!(has_header(
        "[cols=\"1,1\",options=\"header\"]\n|===\n|a |b\n|1 |2\n|===\n"
    ));
    assert!(has_header("|===\n|a |b\n\n|1 |2\n|===\n"));
    assert!(!has_header("|===\n|a |b\n|1 |2\n|===\n"));
    assert!(!has_header("|===\n\n|a |b\n\n|1 |2\n|===\n"));
    assert!(!has_header("[%noheader]\n|===\n|a |b\n\n|1 |2\n|===\n"));
}

#[tokio::test]
async fn should_charge_expanded_text_to_the_content_budget() {
    let value = "x".repeat(100);
    for source in [
        format!(":a: {value}\n\n{}\n", "{a} ".repeat(20)),
        format!("|===\n100*|{value}\n|===\n"),
    ] {
        let config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_content_size: 1000,
                ..Default::default()
            }),
            ..ExtractionConfig::default()
        };

        let error = AsciiDocExtractor::new()
            .extract_content(source.as_bytes(), "text/asciidoc", &config)
            .await
            .expect_err("expanded text must consume the security budget");

        assert!(error.to_string().contains("Content too large"), "got: {error}");
    }
}
