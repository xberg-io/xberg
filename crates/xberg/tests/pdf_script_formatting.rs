#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use lopdf::{Document, Object, Stream, dictionary};
use xberg::core::config::{ExtractionConfig, OutputFormat, PdfBackend, PdfConfig};

const SUPERSCRIPTS: &str = "BT /F1 12 Tf 1 0 0 1 72 700 Tm (7,2 x 10) Tj \
    /F1 8 Tf 3 Ts (9) Tj /F1 12 Tf 0 Ts (/l) Tj ET\n\
    BT /F1 12 Tf 1 0 0 1 72 620 Tm (10) Tj \
    /F1 8 Tf 3 Ts (5) Tj /F1 12 Tf 0 Ts ( KBE/ml) Tj ET\n";
const POSITIONED_SUPERSCRIPTS: &str = "BT /F1 12 Tf 1 0 0 1 72 700 Tm (7,2 x 10) Tj ET\n\
    BT /F1 8 Tf 1 0 0 1 114.696 703 Tm (9) Tj ET\n\
    BT /F1 12 Tf 1 0 0 1 119.144 700 Tm (/l) Tj ET\n\
    BT /F1 12 Tf 1 0 0 1 72 620 Tm (10) Tj ET\n\
    BT /F1 8 Tf 1 0 0 1 85.344 623 Tm (5) Tj ET\n\
    BT /F1 12 Tf 1 0 0 1 89.792 620 Tm ( KBE/ml) Tj ET\n";
const SUBSCRIPT: &str = "BT /F1 12 Tf 1 0 0 1 72 700 Tm (H) Tj \
    /F1 8 Tf -2 Ts (2) Tj /F1 12 Tf 0 Ts (O) Tj ET\n";
const ON_BASELINE: &str = "BT /F1 12 Tf 1 0 0 1 72 700 Tm (10) Tj \
    /F1 8 Tf (9) Tj /F1 12 Tf (/l) Tj ET\n";

fn script_pdf(content: &str) -> Vec<u8> {
    let mut pdf = Document::with_version("1.7");
    let pages = pdf.new_object_id();
    let font = pdf.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let stream = pdf.add_object(Stream::new(dictionary! {}, content.as_bytes().to_vec()));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => stream,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
    });
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1,
        }),
    );
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("script PDF serializes");
    bytes
}

fn markdown(bytes: &[u8]) -> String {
    markdown_with_tables(bytes, false)
}

fn markdown_with_tables(bytes: &[u8], extract_tables: bool) -> String {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        pdf_options: Some(PdfConfig {
            backend: PdfBackend::Native,
            extract_tables,
            ..Default::default()
        }),
        ..Default::default()
    };
    extract_bytes_document_blocking(bytes, "application/pdf", &config)
        .expect("script PDF extracts through the public native pipeline")
        .content
}

#[test]
fn should_decode_script_fixture_with_real_font_and_baseline_changes() {
    let cases = [
        (SUPERSCRIPTS, 21, '9', 700.0),
        (POSITIONED_SUPERSCRIPTS, 21, '9', 703.0),
        (SUBSCRIPT, 3, '2', 700.0),
    ];
    assert_eq!(cases.len(), 3);
    for (content, expected_glyphs, script_char, expected_baseline) in cases {
        let native = xberg_native_pdf::PdfDocument::from_bytes(script_pdf(content)).expect("native parses script PDF");
        assert_eq!(native.page_count().expect("native counts pages"), 1);
        let chars = native.extract_chars(0).expect("native extracts script glyphs");
        assert_eq!(chars.len(), expected_glyphs, "fixture glyph census");
        let scripts = chars
            .iter()
            .filter(|glyph| glyph.char == script_char)
            .collect::<Vec<_>>();
        assert_eq!(scripts.len(), 1, "fixture script census");
        assert_eq!(scripts[0].font_size, 8.0);
        assert_eq!(scripts[0].origin_y, expected_baseline);
        let spans = native
            .extract_page_text_with_script_geometry(0, xberg_native_pdf::document::ReadingOrder::TopToBottom)
            .expect("native extracts script spans");
        let script = spans
            .spans
            .iter()
            .find(|span| span.text == script_char.to_string())
            .expect("script span");
        let default_spans = native
            .extract_page_text_with_options(0, xberg_native_pdf::document::ReadingOrder::TopToBottom)
            .expect("default native spans");
        let default_script = default_spans
            .spans
            .iter()
            .find(|span| span.text == script_char.to_string())
            .expect("default script");
        assert_eq!(
            default_script.bbox.y, 700.0,
            "default native script snapping remains unchanged"
        );
        assert_eq!(script.font_size, 8.0);
        assert_eq!(
            script.bbox.y,
            if content == POSITIONED_SUPERSCRIPTS {
                703.0
            } else {
                700.0
            }
        );
        assert_eq!(
            script.text_rise,
            if content == SUPERSCRIPTS {
                0.375
            } else if content == SUBSCRIPT {
                -0.25
            } else {
                0.0
            }
        );
        assert!(scripts[0].origin_x > 72.0, "script follows its base");
    }
}

#[test]
fn should_preserve_numeric_superscripts_on_their_own_visual_lines() {
    let cases = [SUPERSCRIPTS, POSITIONED_SUPERSCRIPTS];
    assert_eq!(cases.len(), 2);
    for content in cases {
        let output = markdown(&script_pdf(content));
        let expected = ["7,2 x 10<sup>9</sup>/l", "10<sup>5</sup> KBE/ml"];
        assert_eq!(expected.len(), 2);
        for value in expected {
            assert_eq!(
                output.matches(value).count(),
                1,
                "expected exponent exactly once: {output:?}"
            );
        }
        assert_eq!(
            output.matches("<sup>").count() + output.matches("</sup>").count(),
            4,
            "two paired exponent markers: {output:?}"
        );
    }
}

#[test]
fn should_preserve_subscript_between_base_and_suffix() {
    assert_eq!(markdown(&script_pdf(SUBSCRIPT)).trim(), "H<sub>2</sub>O");
}

#[test]
fn should_preserve_prose_scripts_when_heuristic_table_detection_is_enabled() {
    let cases = [
        (SUPERSCRIPTS, "7,2 x 10<sup>9</sup>/l", 4),
        (POSITIONED_SUPERSCRIPTS, "7,2 x 10<sup>9</sup>/l", 4),
        (SUBSCRIPT, "H<sub>2</sub>O", 2),
    ];
    assert_eq!(cases.len(), 3);
    for (content, expected, expected_markers) in cases {
        let bytes = script_pdf(content);
        let without_tables = markdown_with_tables(&bytes, false);
        let with_tables = markdown_with_tables(&bytes, true);
        assert_eq!(
            with_tables.matches(expected).count(),
            1,
            "table detection must preserve the script exactly once: {with_tables:?}"
        );
        let marker_count = if content == SUBSCRIPT {
            with_tables.matches("<sub>").count() + with_tables.matches("</sub>").count()
        } else {
            with_tables.matches("<sup>").count() + with_tables.matches("</sup>").count()
        };
        assert_eq!(marker_count, expected_markers);
        assert_eq!(with_tables, without_tables, "table detection must not change prose");
    }
}

#[test]
fn should_keep_same_baseline_digits_plain_with_table_detection_enabled() {
    let bytes = script_pdf(ON_BASELINE);
    let without_tables = markdown_with_tables(&bytes, false);
    let with_tables = markdown_with_tables(&bytes, true);
    assert_eq!(with_tables, without_tables);
    assert_eq!(with_tables.matches('9').count(), 1);
    assert_eq!(with_tables.matches('^').count(), 0);
    assert_eq!(with_tables.matches("<sub>").count(), 0);
}

#[test]
fn should_leave_a_smaller_digit_on_the_base_baseline_unannotated() {
    let output = markdown(&script_pdf(ON_BASELINE));
    assert_eq!(
        output.matches('^').count(),
        0,
        "same-baseline digit is not an exponent: {output:?}"
    );
    assert_eq!(
        output.matches("<sub>").count(),
        0,
        "same-baseline digit is not a subscript: {output:?}"
    );
    assert_eq!(
        output.matches('9').count(),
        1,
        "same-baseline digit remains present: {output:?}"
    );
}

#[test]
fn should_preserve_multidigit_exponents_and_multiple_internal_subscripts() {
    let cases = [
        (
            "BT /F1 12 Tf 1 0 0 1 72 700 Tm (10) Tj /F1 8 Tf 3 Ts (12) Tj /F1 12 Tf 0 Ts (/l) Tj ET",
            "10<sup>12</sup>/l",
        ),
        (
            "BT /F1 12 Tf 1 0 0 1 72 700 Tm (H) Tj /F1 8 Tf -2 Ts (2) Tj /F1 12 Tf 0 Ts (SO) Tj /F1 8 Tf -2 Ts (4) Tj /F1 12 Tf 0 Ts ( solution) Tj ET",
            "H<sub>2</sub>SO<sub>4</sub> solution",
        ),
    ];
    assert_eq!(cases.len(), 2);
    for (content, expected) in cases {
        assert_eq!(markdown(&script_pdf(content)).trim(), expected);
    }
}

#[test]
fn should_keep_displaced_exponent_on_its_wrapped_visual_line() {
    let content = "BT /F1 12 Tf 1 0 0 1 72 700 Tm (First visual line) Tj ET\n\
        BT /F1 12 Tf 1 0 0 1 72 682 Tm (10) Tj /F1 8 Tf 4 Ts (9) Tj /F1 12 Tf 0 Ts (/l) Tj ET";
    let output = markdown(&script_pdf(content));
    assert_eq!(
        output.matches("10<sup>9</sup>/l").count(),
        1,
        "upper-range shift: {output:?}"
    );
    assert!(output.find("First visual line").unwrap() < output.find("10<sup>9</sup>/l").unwrap());
}

#[test]
fn should_keep_confirmed_numeric_note_separate_from_a_true_exponent() {
    let content = "BT /F1 12 Tf 1 0 0 1 72 700 Tm (Clause 123) Tj /F1 8 Tf 3 Ts (1) Tj /F1 12 Tf 0 Ts ( continues.) Tj ET\n\
        BT /F1 12 Tf 1 0 0 1 72 660 Tm (Rate 10) Tj /F1 8 Tf 3 Ts (1) Tj /F1 12 Tf 0 Ts (+ 2 units) Tj ET\n\
        BT /F1 6 Tf 1 0 0 1 72 100 Tm (1) Tj /F1 8 Tf ( footnote body) Tj ET";
    let output = markdown(&script_pdf(content));
    assert!(output.contains("Clause 123 1 continues."), "note reference: {output:?}");
    assert_eq!(
        output.matches("Rate 10<sup>1</sup>+ 2 units").count(),
        1,
        "expression: {output:?}"
    );
    assert_eq!(
        output.matches("<sup>").count() + output.matches("</sup>").count(),
        2,
        "only the exponent is annotated: {output:?}"
    );
}

#[test]
fn should_preserve_scripts_inside_a_detected_ruled_pdf_table_gh2275() {
    let mut content = String::from("0.5 w 0 0 0 RG\n");
    for y in [660, 690, 720, 750] {
        content.push_str(&format!("50 {y} m 550 {y} l S\n"));
    }
    for x in [50, 200, 400, 550] {
        content.push_str(&format!("{x} 660 m {x} 750 l S\n"));
    }
    for (x, y, text) in [
        (60, 730, "Parameter"),
        (210, 730, "Value"),
        (410, 730, "Status"),
        (60, 700, "Count"),
        (410, 700, "Approved"),
        (60, 670, "Compound"),
        (410, 670, "Verified"),
    ] {
        content.push_str(&format!("BT /F1 12 Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET\n"));
    }
    content.push_str("BT /F1 12 Tf 1 0 0 1 210 700 Tm (10) Tj /F1 8 Tf 3 Ts (9) Tj /F1 12 Tf 0 Ts (/l) Tj ET\n");
    content.push_str("BT /F1 12 Tf 1 0 0 1 210 670 Tm (H) Tj /F1 8 Tf -2 Ts (2) Tj /F1 12 Tf 0 Ts (O) Tj ET\n");
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        pdf_options: Some(PdfConfig {
            backend: PdfBackend::Native,
            extract_tables: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let result = extract_bytes_document_blocking(&script_pdf(&content), "application/pdf", &config)
        .expect("ruled script table extracts");
    assert_eq!(result.tables.len(), 1, "fixture must produce one actual table");
    assert_eq!(result.tables[0].cells.len(), 3);
    assert!(result.tables[0].cells.iter().all(|row| row.len() == 3));
    assert_eq!(
        result.content.matches("10<sup>9</sup>/l").count(),
        1,
        "{}",
        result.content
    );
    assert_eq!(
        result.content.matches("H<sub>2</sub>O").count(),
        1,
        "{}",
        result.content
    );
}

fn raised_number_before_words(prefix: &str, number: &str, body: &str, gap: f32) -> Vec<u8> {
    let metrics = script_pdf(&format!(
        "BT /F1 10 Tf 1 0 0 1 72 700 Tm ({prefix}) Tj ET \
         BT /F1 6 Tf 1 0 0 1 72 600 Tm ({number}) Tj ET"
    ));
    let native = xberg_native_pdf::PdfDocument::from_bytes(metrics).expect("native parses source metrics");
    let chars = native.extract_chars(0).expect("source advances");
    let prefix_width: f32 = chars
        .iter()
        .filter(|ch| ch.font_size == 10.0)
        .map(|ch| ch.advance_width)
        .sum();
    let number_width: f32 = chars
        .iter()
        .filter(|ch| ch.font_size == 6.0)
        .map(|ch| ch.advance_width)
        .sum();
    let number_x = 72.0 + prefix_width;
    let body_x = number_x + number_width + gap;
    script_pdf(&format!(
        "BT /F1 10 Tf 1 0 0 1 72 700 Tm ({prefix}) Tj ET \
         BT /F1 6 Tf 1 0 0 1 {number_x} 702.5 Tm ({number}) Tj ET \
         BT /F1 10 Tf 1 0 0 1 {body_x} 700 Tm ({body}) Tj ET"
    ))
}

#[test]
fn should_keep_a_mid_sentence_raised_number_joined_to_the_following_word() {
    let bytes = raised_number_before_words("The finding was reported in the", "5", "survey that followed", 2.0);
    assert_eq!(
        markdown(&bytes).trim(),
        "The finding was reported in the<sup>5</sup>survey that followed"
    );
}

#[test]
fn should_separate_a_raised_numeric_note_at_the_paragraph_start() {
    let bytes = raised_number_before_words("", "5", "The survey that followed", 2.0);
    assert_eq!(markdown(&bytes).trim(), "5 The survey that followed");
}

#[test]
fn should_use_the_source_gap_for_a_raised_isotope_like_prefix() {
    for (gap, expected) in [(0.0, "13C NMR"), (2.0, "13 C NMR")] {
        let bytes = raised_number_before_words("", "13", "C NMR", gap);
        let native =
            xberg_native_pdf::PdfDocument::from_bytes(bytes.clone()).expect("native parses isotope-like source");
        let page = native
            .extract_page_text_with_script_geometry(0, xberg_native_pdf::document::ReadingOrder::TopToBottom)
            .expect("native source geometry");
        let number = page.spans.iter().find(|span| span.text == "13").expect("raised number");
        let body = page
            .spans
            .iter()
            .find(|span| span.text == "C NMR")
            .expect("following words");
        assert_eq!(number.font_size, 6.0);
        assert_eq!(body.font_size, 10.0);
        let chars = native.extract_chars(0).expect("native baseline geometry");
        let raised = chars.iter().find(|ch| ch.char == '1').expect("raised digit");
        let base = chars.iter().find(|ch| ch.char == 'C').expect("base letter");
        assert!((raised.origin_y - base.origin_y - 2.5).abs() < 0.001);
        assert!((body.bbox.x - number.bbox.right() - gap).abs() < 0.001);
        assert_eq!(markdown(&bytes).trim(), expected, "{gap}pt source gap");
    }
}

fn regression_page_markdown(name: &str) -> Option<String> {
    regression_page_content(name, OutputFormat::Markdown)
}

fn regression_page_plain(name: &str) -> Option<String> {
    regression_page_content(name, OutputFormat::Plain)
}

fn regression_page_content(name: &str, output_format: OutputFormat) -> Option<String> {
    let skip = std::env::var_os("XBERG_REGRESSION_PAGES_SKIP").is_some_and(|value| value == "1");
    if skip {
        assert!(
            std::env::var_os("CI").is_none(),
            "XBERG_REGRESSION_PAGES_SKIP=1 must not be set in CI"
        );
        return None;
    }
    let path = helpers::get_test_file_path(&format!("pdf/regression_pages/{name}.pdf"));
    assert!(
        path.exists(),
        "{name}.pdf is missing. The corpus is fetched with: python3 test_documents/scripts/fetch_corpus.py"
    );
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format,
        ..Default::default()
    };
    let document = helpers::extract_uri_document_blocking(&path, Some("application/pdf"), &config)
        .expect("regression page extracts");
    Some(document.content)
}

fn marker_only_paragraphs(markdown: &str) -> Vec<&str> {
    markdown
        .lines()
        .map(str::trim)
        .filter(|line| {
            let digits = line.chars().filter(|ch| !ch.is_whitespace()).collect::<String>();
            (1..=3).contains(&digits.len()) && digits.chars().all(|ch| ch.is_ascii_digit() || ch == '′')
        })
        .collect()
}

#[test]
fn should_keep_raised_exponents_inside_their_line_on_a_real_page() {
    let Some(markdown) = regression_page_markdown("gutenberg-36670-p106") else {
        return;
    };
    // The native math pass writes this line as TeX with both brackets and exponents inside it.
    assert!(
        markdown.contains("Therefore $(x+3y)^{2}-16a^{2}=(x+3y+4a)(x+3y-4a).$"),
        "{markdown}"
    );
}

#[test]
fn should_attach_the_first_author_ordinal_on_arxiv_01153_page_1() {
    let Some(markdown) = regression_page_markdown("arxiv-2403.01153v1-p1") else {
        return;
    };
    assert!(markdown.contains("1<sup>st</sup> Zhiyuan He"), "{markdown}");
    assert!(
        !markdown
            .lines()
            .any(|line| { matches!(line.trim(), "st nd rd th" | "st nd rd") }),
        "{markdown}"
    );
}

#[test]
fn should_keep_the_squared_parenthesized_term_on_gutenberg_36670_page_106() {
    let Some(markdown) = regression_page_markdown("gutenberg-36670-p106") else {
        return;
    };
    // The native math pass writes these formulas as TeX, each with every exponent of the source.
    for expression in [
        "Resolve into factors $a^{2}-(3b-5c)^{2}.$",
        "Therefore $a^{2}-(3b-5c)^{2}=",
    ] {
        assert!(markdown.contains(expression), "missing {expression:?} in\n{markdown}");
    }
}

#[test]
fn gutenberg_page_106_keeps_all_source_verified_exponents() {
    let Some(markdown) = regression_page_markdown("gutenberg-36670-p106") else {
        return;
    };
    // The native math pass writes the exercises as TeX, each label set apart from its formula;
    // each line keeps every exponent the source PDF sets.
    for line in [
        "Therefore $(x+3y)^{2}-16a^{2}=(x+3y+4a)(x+3y-4a).$",
        "2. Resolve into factors $a^{2}-(3b-5c)^{2}.$",
        "Therefore $a^{2}-(3b-5c)^{2}=(a+3b-5c)(a-3b+5c).$",
        "$$14.\\ 16c^{2}-(a-5b)^{2}.$$",
        "$$19.\\ 16a^{2}-(2b+5c)^{2}.$$",
        "$$20.\\ 25c^{2}-(3a-2x)^{2}.$$",
        "$$9.\\ c^{2}-(a-2b)^{2}.$$",
        "$$16.\\ b^{2}-(a-2x)^{2}.$$",
    ] {
        assert!(
            markdown.lines().any(|candidate| candidate == line),
            "missing {line:?} in\n{markdown}"
        );
    }
    assert_eq!(marker_only_paragraphs(&markdown), ["98"], "{markdown}");
    let expected = include_str!("fixtures/pdf/regression_pages/gutenberg-36670-p106.md");
    assert_eq!(markdown.trim_end(), expected.trim_end());
}

#[test]
fn gutenberg_page_106_keeps_the_exercise_list_out_of_a_table() {
    let Some(markdown) = regression_page_markdown("gutenberg-36670-p106") else {
        return;
    };
    // The exercises are two columns of numbered formulas, not a data table; table detection
    // must leave the region to the math pass (GH#4969).
    assert!(!markdown.contains("| 1. ( x + y )"), "{markdown}");
    for line in [
        "$$1.\\ (x+y)^{2}-z^{2}.$$",
        "$$10.\\ (2a+5c)^{2}-1.$$",
        "$$19.\\ 16a^{2}-(2b+5c)^{2}.$$",
    ] {
        assert!(
            markdown.lines().any(|candidate| candidate == line),
            "missing {line:?} in\n{markdown}"
        );
    }
}

#[test]
fn gutenberg_page_106_plain_keeps_the_exercise_list_out_of_a_table() {
    let Some(plain) = regression_page_plain("gutenberg-36670-p106") else {
        return;
    };
    let expected = include_str!("fixtures/pdf/regression_pages/gutenberg-36670-p106.plain.txt");
    assert_eq!(plain.trim_end(), expected.trim_end());
}

#[test]
fn should_keep_a_footnote_mark_inside_its_sentence_on_a_real_page() {
    let Some(markdown) = regression_page_markdown("fr-2026-08190-hcbs-p2") else {
        return;
    };
    assert_eq!(marker_only_paragraphs(&markdown), Vec::<&str>::new(), "{markdown}");
    assert!(
        markdown.contains("State Medicaid Director Letter \\# 22–003"),
        "{markdown}"
    );
}

#[test]
fn should_keep_list_steps_and_a_word_beside_an_icon_in_their_sentences_on_real_pages() {
    let Some(steps) = regression_page_markdown("irs-p946--2024-p20") else {
        return;
    };
    // The page draws each dash touching the amount after it and no space glyph, so the
    // amount follows the closing emphasis directly; `Step 4—Using` keeps a space because
    // a closing `**` before a letter would not close the emphasis.
    for line in [
        "**_Step 3\u{2014}_**$20,000 ($1,240,000 \u{2212} $1,220,000).",
        "**_Step 4\u{2014}_** Using $20,000 (from Step 3) as taxable income, XYZ's hypothetical charitable \
         contribution (limited to 10% of taxable income) is $2,000.",
        "**_Step 7\u{2014}_**$20,000 ($1,240,000 \u{2212} $1,220,000).",
    ] {
        assert!(
            steps.lines().any(|candidate| candidate == line),
            "missing {line:?} in\n{steps}"
        );
    }
    let Some(caution) = regression_page_markdown("irs-p946--2024-p23") else {
        return;
    };
    for line in [
        "*If any qualified zone property placed in service during a particular year ceases to be used in an*",
        "- Qualified reuse and recycling property.",
        "- Certain qualified property acquired after September 27, 2017.",
    ] {
        assert!(
            caution.lines().any(|candidate| candidate == line),
            "missing {line:?} in\n{caution}"
        );
    }
    assert!(!caution.contains("\n- \n"), "{caution}");
}

const SUBSCRIPTED_BASE_WITH_EXPONENT: &str = "BT /F1 12 Tf 1 0 0 1 72 700 Tm (g) Tj ET\n\
    BT /F1 8 Tf 1 0 0 1 79 704.5 Tm (j) Tj ET\n\
    BT /F1 8 Tf 1 0 0 1 79.2 696 Tm (K) Tj ET\n\
    BT /F1 6 Tf 1 0 0 1 84.7 697.5 Tm (+) Tj ET\n\
    BT /F1 12 Tf 1 0 0 1 92 700 Tm ( tail) Tj ET\n";

#[test]
fn should_keep_the_plus_of_a_subscripted_base_out_of_the_exponent_of_the_base() {
    let content = markdown(&script_pdf(SUBSCRIPTED_BASE_WITH_EXPONENT));
    assert!(content.contains("g<sup>j</sup> <sub>K</sub><sup>+</sup>"), "{content}");
}

fn inline_superscript_pdf(prefix: &str, mark: &str, tail: &str, overhang: f32) -> Vec<u8> {
    let metrics = script_pdf(&format!(
        "BT /F1 12 Tf 1 0 0 1 72 700 Tm ({prefix}) Tj ET\n\
         BT /F1 8.04 Tf 1 0 0 1 72 600 Tm ({mark}) Tj ET"
    ));
    let native = xberg_native_pdf::PdfDocument::from_bytes(metrics).expect("native parses script metrics");
    let chars = native.extract_chars(0).expect("script advances");
    let prefix_width: f32 = chars
        .iter()
        .filter(|glyph| (glyph.font_size - 12.0).abs() < 0.01)
        .map(|glyph| glyph.advance_width)
        .sum();
    let mark_width: f32 = chars
        .iter()
        .filter(|glyph| (glyph.font_size - 8.04).abs() < 0.01)
        .map(|glyph| glyph.advance_width)
        .sum();
    // The producer's advance can end a hair past the mark's origin, as on the reported PDF; a
    // negative gap inside `SnapReach`'s kerning slack must still read as attached. ~keep
    let mark_x = 72.0 + prefix_width - overhang;
    let tail_x = mark_x + mark_width;
    script_pdf(&format!(
        "BT /F1 12 Tf 1 0 0 1 72 700 Tm ({prefix}) Tj ET\n\
         BT /F1 8.04 Tf 1 0 0 1 {mark_x} 704.56 Tm ({mark}) Tj ET\n\
         BT /F1 12 Tf 1 0 0 1 {tail_x} 700 Tm ({tail}) Tj ET"
    ))
}

#[test]
fn should_keep_an_inline_superscript_ordinal_in_its_sentence() {
    let bytes = inline_superscript_pdf(
        "The appeal was refused on 2",
        "nd",
        " June, 2021 of an application.",
        0.02,
    );
    let output = markdown(&bytes);
    assert_eq!(
        output.trim(),
        "The appeal was refused on 2<sup>nd</sup> June, 2021 of an application.",
        "{output:?}"
    );
    assert_eq!(output.matches("<sup>").count(), 1, "one ordinal annotation: {output:?}");
}

#[test]
fn should_keep_a_lone_raised_footnote_mark_as_it_was() {
    // A single glyph is below the ordinal run's measured width, so the wider reach leaves it
    // exactly as it was: an inline superscript, not a suffix joined onto the preceding line.
    let bytes = inline_superscript_pdf("Clause 123", "1", " continues.", 0.0);
    assert_eq!(markdown(&bytes).trim(), "Clause 123<sup>1</sup> continues.");
}
