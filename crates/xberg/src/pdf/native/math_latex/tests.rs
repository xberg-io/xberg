use super::glyphs::{MathFont, math_font, spell_glyph};
use super::reliability::tex_is_reliable;
use super::{Delimiters, is_equation_number, rewrite_math_spans_with};
use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::layout::TextSpan;

/// Rewrite the math of one page as `$`-delimited LaTeX, or `None` when nothing changes.
fn rewrite_math_spans(spans: &[TextSpan]) -> Option<Vec<TextSpan>> {
    rewrite_math_spans_with(spans, Delimiters::Dollars)
}

fn span(text: &str, font: &str, size: f32, x: f32, width: f32, baseline: f32) -> TextSpan {
    TextSpan {
        text: text.to_string(),
        bbox: Rect::new(x, baseline, width, size),
        font_name: font.into(),
        font_size: size,
        ..TextSpan::default()
    }
}

fn texts(spans: &[TextSpan]) -> Vec<&str> {
    spans.iter().map(|span| span.text.as_str()).collect()
}

#[test]
fn should_classify_tex_math_families_and_leave_text_fonts_alone() {
    assert_eq!(math_font("ABCDEF+CMMI10"), Some(MathFont::Italic));
    assert_eq!(math_font("CMEX10"), Some(MathFont::Italic));
    assert_eq!(math_font("CMSY10"), Some(MathFont::Symbol));
    assert_eq!(math_font("MSBM10"), Some(MathFont::Blackboard));
    assert_eq!(math_font("EUFM10"), Some(MathFont::Fraktur));
    assert_eq!(math_font("LatinModernMath-Regular"), Some(MathFont::Italic));
    assert_eq!(math_font("Cambria Math"), Some(MathFont::Italic));
    for text_font in [
        "CMR10",
        "ABCDEF+CMTI10",
        "CMBX12",
        "SymbolMT",
        "Mathematica1Mono-Bold",
        "Times-Roman",
    ] {
        assert_eq!(math_font(text_font), None, "{text_font}");
    }
}

#[test]
fn should_spell_glyphs_as_latex() {
    let spell = |c: char, font: Option<MathFont>| spell_glyph(c, font).tex;
    assert_eq!(spell('α', Some(MathFont::Italic)), "\\alpha");
    assert!(spell_glyph('α', Some(MathFont::Italic)).command);
    assert_eq!(spell('≤', Some(MathFont::Symbol)), "\\leq");
    assert_eq!(spell('∂', Some(MathFont::Italic)), "\\partial");
    assert_eq!(spell('R', Some(MathFont::Blackboard)), "\\mathbb{R}");
    assert_eq!(spell('g', Some(MathFont::Fraktur)), "\\mathfrak{g}");
    assert_eq!(spell('L', Some(MathFont::Symbol)), "\\mathcal{L}");
    assert_eq!(spell('ℝ', None), "\\mathbb{R}");
    assert_eq!(spell('−', Some(MathFont::Symbol)), "-");
    assert_eq!(spell('′', Some(MathFont::Symbol)), "'");
    assert_eq!(spell('x', Some(MathFont::Italic)), "x");
    assert_eq!(spell('\u{FFFD}', Some(MathFont::Italic)), "");
}

/// The CMMI `grave` slot draws `ℓ`; a text font's backtick stays a backtick.
#[test]
fn should_spell_the_cmmi_grave_slot_as_ell() {
    assert_eq!(spell_glyph('`', Some(MathFont::Italic)).tex, "\\ell");
    assert!(spell_glyph('`', Some(MathFont::Italic)).command);
    assert_eq!(spell_glyph('`', None).tex, "`");
}

#[test]
fn should_recognize_equation_numbers() {
    for number in ["(4)", "(2.13)", "(A.1)", "(3b)"] {
        assert!(is_equation_number(number), "{number}");
    }
    for text in ["4", "(a)", "()", "(x+1)"] {
        assert!(!is_equation_number(text), "{text}");
    }
}

#[test]
fn should_leave_a_page_without_math_fonts_untouched() {
    let spans = vec![
        span("Throughout this paper, x = 2 and", "CMR10", 10.0, 100.0, 150.0, 700.0),
        span("y2 holds.", "CMR10", 10.0, 100.0, 40.0, 688.0),
    ];
    assert!(rewrite_math_spans(&spans).is_none());
}

#[test]
fn should_write_a_display_equation_with_a_superscript() {
    let spans = vec![
        span(
            "Throughout this paper, we use the definition",
            "CMR10",
            10.0,
            100.0,
            200.0,
            730.0,
        ),
        span("z", "ABCDEF+CMMI10", 10.0, 200.0, 5.0, 700.0),
        span("≡", "ABCDEF+CMSY10", 10.0, 208.0, 8.0, 700.0),
        span("2", "ABCDEF+CMR10", 10.0, 219.0, 5.0, 700.0),
        span("r", "ABCDEF+CMMI10", 10.0, 224.0, 4.5, 700.0),
        span("2", "ABCDEF+CMR7", 7.0, 228.8, 4.0, 703.6),
        span("−", "ABCDEF+CMSY10", 10.0, 235.0, 7.8, 700.0),
        span("1,", "ABCDEF+CMR10", 10.0, 245.0, 7.0, 700.0),
        span("(4)", "ABCDEF+CMR10", 10.0, 400.0, 13.0, 700.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("display equation is rewritten");
    assert_eq!(
        texts(&rewritten),
        [
            "Throughout this paper, we use the definition",
            "$$z\\equiv2r^{2}-1,$$",
            "(4)"
        ]
    );
    assert_eq!(rewritten[1].bbox.y, 700.0);
    assert_eq!(rewritten[1].bbox.x, 200.0);
}

#[test]
fn should_wrap_an_inline_subscript_and_keep_the_prose() {
    let spans = vec![
        span("where", "CMR10", 10.0, 100.0, 25.0, 700.0),
        span("δ", "CMMI10", 10.0, 128.0, 5.0, 700.0),
        span("n,n", "CMMI7", 7.0, 133.0, 10.0, 698.5),
        span("represents the Kronecker delta.", "CMR10", 10.0, 146.0, 130.0, 700.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("inline formula is rewritten");
    assert_eq!(
        texts(&rewritten),
        ["where", "$\\delta_{n,n}$", "represents the Kronecker delta."]
    );
}

#[test]
fn should_stack_a_numerator_over_a_denominator() {
    let spans = vec![
        span("x", "CMMI10", 10.0, 200.0, 5.0, 700.0),
        span("=", "CMR10", 10.0, 208.0, 7.8, 700.0),
        span("1", "CMR10", 10.0, 221.0, 5.0, 706.8),
        span("2", "CMR10", 10.0, 221.0, 5.0, 693.1),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("fraction is rewritten");
    assert_eq!(texts(&rewritten), ["$$x=\\frac{1}{2}$$"]);
}

/// A complete fraction equality set at script size on a page of larger prose: its axis holds
/// only the signs and the full stop, so the operand that keeps it a formula is in its fraction
/// parts, not on the axis (#3487).
#[test]
fn should_keep_a_fraction_equality_set_at_script_size() {
    let spans = vec![
        span("Exercise", "CMR10", 10.0, 100.0, 40.0, 700.0),
        span("−", "CMSY10", 6.0, 200.0, 4.6, 680.0),
        span("2", "CMR8", 4.2, 207.5, 2.1, 682.4),
        span("4", "CMR8", 4.2, 207.5, 2.1, 677.6),
        span("=", "CMR10", 6.0, 214.0, 4.7, 680.0),
        span("−", "CMSY10", 6.0, 222.0, 4.6, 680.0),
        span("13", "CMR8", 4.2, 229.5, 4.2, 682.4),
        span("26", "CMR8", 4.2, 229.5, 4.2, 677.6),
        span(".", "CMR10", 6.0, 238.0, 1.6, 680.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the equality is rewritten");
    assert_eq!(texts(&rewritten), ["Exercise", "$$-\\frac{2}{4}=-\\frac{13}{26}.$$"]);
}

/// Two prose sizes used equally often: the body size is the larger on every run, where
/// `HashMap` iteration order alone once picked either and changed a script-size group's refusal
/// with it.
#[test]
fn should_pick_one_body_size_when_two_are_equally_frequent() {
    let spans = [
        span("one line of body text", "CMR10", 12.0, 100.0, 100.0, 700.0),
        span("one line of smaller text", "CMR10", 10.0, 100.0, 100.0, 680.0),
    ];
    let pieces: Vec<super::Piece<'_>> = spans
        .iter()
        .enumerate()
        .filter_map(|(index, span)| super::Piece::new(index, span, span.bbox.y))
        .collect();
    for _ in 0..64 {
        assert_eq!(super::body_size(&pieces), 12.0);
    }
}

#[test]
fn should_keep_aligned_rows_as_separate_equations() {
    let spans = vec![
        span("a", "CMMI10", 10.0, 200.0, 5.0, 700.0),
        span("=", "CMR10", 10.0, 208.0, 7.8, 700.0),
        span("b", "CMMI10", 10.0, 219.0, 5.0, 700.0),
        span("c", "CMMI10", 10.0, 200.0, 5.0, 689.0),
        span("=", "CMR10", 10.0, 208.0, 7.8, 689.0),
        span("d", "CMMI10", 10.0, 219.0, 5.0, 689.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("rows are rewritten");
    assert_eq!(texts(&rewritten), ["$$a=b$$", "$$c=d$$"]);
}

#[test]
fn should_leave_a_lone_inline_symbol_and_list_bullets_as_they_are() {
    let symbol = vec![
        span("where", "CMR10", 10.0, 100.0, 25.0, 700.0),
        span("r", "CMMI10", 10.0, 128.0, 4.5, 700.0),
        span("is the radius.", "CMR10", 10.0, 135.0, 60.0, 700.0),
    ];
    assert!(rewrite_math_spans(&symbol).is_none());
    let bullet = vec![
        span("•", "CMSY10", 10.0, 100.0, 5.0, 700.0),
        span("First item of the list", "CMR10", 10.0, 110.0, 90.0, 700.0),
    ];
    assert!(rewrite_math_spans(&bullet).is_none());
}

#[test]
fn should_ignore_rotated_math() {
    let mut rotated = span("x", "CMMI10", 10.0, 200.0, 5.0, 700.0);
    rotated.rotation_degrees = 90.0;
    let mut script = span("2", "CMR7", 7.0, 205.0, 4.0, 703.6);
    script.rotation_degrees = 90.0;
    assert!(rewrite_math_spans(&[rotated, script]).is_none());
}

/// The page's spans as the plain path reads them, and the page's math rewrite.
fn fixture_page(relative: &str, page: usize) -> Option<(Vec<TextSpan>, Option<Vec<TextSpan>>)> {
    let Some(bytes) = crate::utils::read_test_fixture(relative) else {
        assert!(
            std::env::var_os("XBERG_REQUIRE_TEST_FIXTURES").is_none_or(|value| value != "1"),
            "XBERG_REQUIRE_TEST_FIXTURES=1 but {relative} is missing"
        );
        return None;
    };
    let document = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("fixture PDF must parse");
    let spans = document
        .extract_spans_with_reading_order(page, xberg_native_pdf::document::ReadingOrder::ColumnAware)
        .expect("fixture page must extract");
    let rewritten = super::rewrite_page_math(&document, page, &spans);
    Some((spans, rewritten))
}

#[test]
#[ignore = "arXiv 1509.07624 is not in the test_documents corpus lock, so CI cannot fetch it"]
fn should_rewrite_the_definition_on_an_arxiv_page() {
    // Page 6 of arXiv 1509.07624 sets `z ≡ 2r² − 1, (4)` as a display equation in CMMI/CMSY.
    let Some((spans, rewritten)) = fixture_page(".corpus-cache/pdf/1509.07624.pdf", 5) else {
        return;
    };
    let rewritten = rewritten.expect("a TeX math page has formulas");
    let display = rewritten
        .iter()
        .find(|span| span.text.starts_with("$$") && span.text.contains("\\equiv"))
        .unwrap_or_else(|| panic!("no display equation in {:?}", texts(&rewritten)));
    assert!(display.text.contains("r^{2}"), "{}", display.text);
    assert!(
        rewritten.iter().any(|span| span.text.trim() == "(4)"),
        "equation number kept"
    );
    // A span outside every formula is unchanged, or lost only the closing bracket a formula took.
    for span in rewritten.iter().filter(|span| !span.text.starts_with('$')) {
        assert!(
            spans
                .iter()
                .any(|source| source.text == span.text && source.bbox == span.bbox
                    || (source.text.ends_with(span.text.as_str()) && source.text.starts_with([')', ']']))),
            "a span outside any formula changed: {:?}",
            span.text
        );
    }
}

#[test]
fn should_not_touch_a_page_without_tex_math() {
    let Some((_, rewritten)) = fixture_page("pdf/embedded_images_tables.pdf", 0) else {
        return;
    };
    assert!(rewritten.is_none());
}

#[test]
fn should_delimit_formulas_with_sentinels_for_structure_assembly() {
    use super::sentinels::{INLINE_CLOSE, INLINE_OPEN};
    let spans = vec![
        span("where", "CMR10", 10.0, 100.0, 25.0, 700.0),
        span("δ", "CMMI10", 10.0, 128.0, 5.0, 700.0),
        span("n,n", "CMMI7", 7.0, 133.0, 10.0, 698.5),
        span("represents the Kronecker delta.", "CMR10", 10.0, 146.0, 130.0, 700.0),
    ];
    let rewritten = super::rewrite_math_spans_with(&spans, super::Delimiters::Sentinels).expect("inline formula");
    assert_eq!(rewritten[1].text, format!("{INLINE_OPEN}\\delta_{{n,n}}{INLINE_CLOSE}"));
}

#[test]
fn should_take_the_closing_bracket_from_the_following_prose() {
    let mut closing = span(") is", "CMR10", 10.0, 129.5, 14.0, 700.0);
    closing.char_widths = vec![4.0, 3.0, 3.0, 4.0];
    let spans = vec![
        span("the", "CMR10", 10.0, 90.0, 15.0, 700.0),
        span("G", "CMMI10", 10.0, 110.0, 7.0, 700.0),
        span("(", "CMR10", 10.0, 117.0, 4.0, 700.0),
        span("t", "CMMI10", 10.0, 121.0, 4.0, 700.0),
        span("σ", "CMMI7", 7.0, 125.0, 4.0, 703.6),
        closing,
    ];
    let rewritten = rewrite_math_spans(&spans).expect("inline formula is rewritten");
    assert_eq!(texts(&rewritten), ["the", "$G(t^{\\sigma})$", " is"]);
    assert_eq!(rewritten[2].bbox.x, 133.5);
    assert_eq!(rewritten[2].char_widths, [3.0, 3.0, 4.0]);
}

#[test]
fn should_leave_a_footnote_mark_after_inline_math_outside_it() {
    let spans = vec![
        span("rules choose", "CMR10", 10.0, 70.0, 55.0, 700.0),
        span("a", "CMMI10", 10.0, 128.0, 5.0, 700.0),
        span(".", "CMMI10", 10.0, 133.0, 3.0, 700.0),
        span("2", "CMR7", 7.0, 136.0, 4.0, 704.0),
        span("We only discuss", "CMR10", 10.0, 143.0, 70.0, 700.0),
    ];
    assert!(rewrite_math_spans(&spans).is_none());
}

#[test]
fn should_leave_a_table_column_of_negative_numbers_untouched() {
    let mut spans = Vec::new();
    for (row, value) in ["3.4", "12.5", "0.7"].iter().enumerate() {
        let baseline = 700.0 - 15.0 * row as f32;
        spans.push(span("Row", "CMR10", 10.0, 100.0, 20.0, baseline));
        spans.push(span("−", "CMSY10", 10.0, 200.0, 7.8, baseline));
        spans.push(span(value, "CMR10", 10.0, 208.0, 16.0, baseline));
        spans.push(span("1.25", "CMR10", 10.0, 236.0, 18.0, baseline));
        spans.push(span("−", "CMSY10", 10.0, 266.0, 7.8, baseline));
        spans.push(span("4.0", "CMR10", 10.0, 274.0, 12.0, baseline));
    }
    assert!(rewrite_math_spans(&spans).is_none());
}

#[test]
fn should_map_annotation_offsets_across_resolved_sentinels() {
    use super::sentinels::{INLINE_CLOSE, INLINE_OPEN, resolve, strip};
    let text = format!("a {INLINE_OPEN}x^{{2}}{INLINE_CLOSE} b");
    let resolved = resolve(&text, true);
    assert_eq!(resolved.text, "a $x^{2}$ b");
    assert_eq!(resolved.math.len(), 1);
    assert_eq!(&resolved.text[resolved.math[0].start..resolved.math[0].end], "$x^{2}$");
    let b = text.rfind('b').unwrap();
    assert_eq!(&resolved.text[resolved.remap(b)..], "b");
    assert_eq!(resolve(&text, false).text, "a x^{2} b");
    assert_eq!(strip(&text), "a x^{2} b");
}

/// The definition `z ≡ 2r² − 1,` with every glyph run drawn twice, a fake-bold overdraw.
#[test]
fn should_write_an_overdrawn_formula_once() {
    let mut spans = Vec::new();
    for offset in [0.0, 0.3] {
        spans.extend([
            span("z", "CMMI10", 10.0, 200.0 + offset, 5.0, 700.0),
            span("≡", "CMSY10", 10.0, 208.0 + offset, 8.0, 700.0),
            span("2", "CMR10", 10.0, 219.0 + offset, 5.0, 700.0),
            span("r", "CMMI10", 10.0, 224.0 + offset, 4.5, 700.0),
            span("2", "CMR7", 7.0, 228.8 + offset, 4.0, 703.6),
            span("−", "CMSY10", 10.0, 235.0 + offset, 7.8, 700.0),
            span("1,", "CMR10", 10.0, 245.0 + offset, 7.0, 700.0),
        ]);
    }
    let rewritten = rewrite_math_spans(&spans).expect("display equation is rewritten");
    assert_eq!(texts(&rewritten), ["$$z\\equiv2r^{2}-1,$$"]);
}

/// Different glyphs drawn over each other on one baseline do not resolve into a formula, so
/// the source text is kept rather than spelled as TeX.
#[test]
fn should_keep_the_source_when_axis_glyphs_collide() {
    let spans = vec![
        span("x", "CMMI10", 10.0, 200.0, 5.0, 700.0),
        span("y", "CMMI10", 10.0, 200.5, 5.0, 700.0),
        span("=", "CMR10", 10.0, 208.0, 7.8, 700.0),
        span("a", "CMMI10", 10.0, 219.0, 5.0, 700.0),
        span("2", "CMR7", 7.0, 224.0, 4.0, 703.6),
    ];
    assert!(rewrite_math_spans(&spans).is_none());
}

/// A raised script with no glyph of the row in reach keeps its place on an empty base; the
/// formula is still written rather than left as loose source glyphs.
#[test]
fn should_write_a_script_with_no_base_on_an_empty_base() {
    let spans = vec![
        span("2", "CMR7", 7.0, 204.0, 4.0, 703.6),
        span("x", "CMMI10", 10.0, 210.0, 5.0, 700.0),
        span("=", "CMR10", 10.0, 218.0, 7.8, 700.0),
        span("y", "CMMI10", 10.0, 229.0, 5.0, 700.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("formula with a baseless script is rewritten");
    assert_eq!(texts(&rewritten), ["$${}^{2}x=y$$"]);
}

/// Two aligned equations put their scripts at the same x; each script's raw baseline is the
/// one recorded at its own row, not the first row's.
#[test]
fn should_restore_each_row_its_own_script_baseline() {
    let row = |baseline: f32| {
        [
            span("a", "CMMI10", 10.0, 200.0, 5.0, baseline),
            span("=", "CMR10", 10.0, 208.0, 7.8, baseline),
            span("r", "CMMI10", 10.0, 219.0, 4.5, baseline),
            span("2", "CMR7", 7.0, 223.5, 4.0, baseline),
        ]
    };
    let spans: Vec<TextSpan> = row(700.0).into_iter().chain(row(680.0)).collect();
    let recorded = [(223.5, 7.0, 700.0, 703.6), (223.5, 7.0, 680.0, 683.6)];
    let (rewritten, _) =
        super::rewrite_with_baselines(&spans, Delimiters::Dollars, &super::RawBaselines::new(&recorded))
            .expect("both rows are rewritten");
    assert_eq!(texts(&rewritten), ["$$a=r^{2}$$", "$$a=r^{2}$$"]);
}

#[test]
fn rebuilt_tex_with_misplaced_scripts_is_not_published() {
    for broken in [
        "=_{2}\\sqrt{1+v1}",
        "\\frac{}{b}",
        "^{x^{3}}",
        "a+_{3}b",
        "\\frac{dy}{dx",
        "3359.7_{-6}^{+1.3}{}_{.}{}_{.}{}_{7}{}_{V}",
    ] {
        assert!(!tex_is_reliable(broken), "{broken}");
    }
    for sound in [
        "\\frac{dy}{dx}=x^{2}+1",
        "e^{-ax}",
        "f_{j+1}'",
        "{}^{14}\\mathrm{C}",
        "{}^{2}W(\\omega)d\\omega.",
        "x_{1}^{2}",
        "(a+b)^{2}",
    ] {
        assert!(tex_is_reliable(sound), "{sound}");
    }
}

const MMI: &str = "RRQMNM+CMMI12";
const MR: &str = "TRYITZ+CMR12";
const MSY12: &str = "LKAHCF+CMSY10";

/// Gutenberg 33283 p161: `y = ∛x`, a CMEX radical drawn above the axis with its degree over
/// the radical's left edge.
#[test]
fn should_write_the_degree_of_a_radical() {
    let spans = vec![
        span("y", MMI, 11.96, 78.27, 5.71, 429.39),
        span("=", MR, 11.96, 87.73, 9.11, 429.39),
        span("p", "QTXDXT+CMEX10", 11.96, 100.80, 11.96, 439.37),
        span("3", "PXXQUV+CMR7", 6.97, 103.47, 3.97, 436.0),
        span("x", MMI, 11.96, 114.0, 6.65, 429.39),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the equation is rewritten");
    assert_eq!(texts(&rewritten), ["$$y=\\sqrt[3]{x}$$"]);
}

/// Gutenberg 38769 p412: a sum sign drawn between two lines of prose, under the span of the
/// first, is set apart from the words of that span.
#[test]
fn should_set_a_math_glyph_under_a_prose_span_apart_from_it() {
    let spans = [
        span(
            "this result might have been",
            "NWIADI+CMR10",
            10.91,
            172.91,
            214.09,
            522.28,
        ),
        span("P", "XXJGHY+CMEX10", 10.91, 198.77, 11.52, 516.91),
        span("derived at once", "NWIADI+CMR10", 10.91, 9.0, 185.29, 508.73),
    ];
    let pieces: Vec<super::Piece<'_>> = spans
        .iter()
        .enumerate()
        .filter_map(|(i, span)| super::Piece::new(i, span, span.bbox.y))
        .collect();
    let apart = super::set_apart(&spans[1], &pieces[1], &pieces).expect("prose covers the glyph");
    assert_eq!(apart.text, " P ");
    assert!(super::set_apart(&spans[0], &pieces[0], &pieces).is_none());
}

/// A radical in a numerator is that fraction's, not the axis row's.
#[test]
fn should_write_a_radical_inside_a_numerator() {
    let spans = vec![
        span("y", MMI, 11.96, 78.27, 5.71, 429.39),
        span("=", MR, 11.96, 87.73, 9.11, 429.39),
        span("p", "QTXDXT+CMEX10", 11.96, 102.0, 11.96, 440.0),
        span("x", MMI, 11.96, 114.0, 6.65, 437.0),
        span("2", MR, 11.96, 105.0, 5.85, 421.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the equation is rewritten");
    assert_eq!(texts(&rewritten), ["$$y=\\frac{\\sqrt{x}}{2}$$"]);
}

/// A script of the radicand belongs inside the radical's argument: `\sqrt[3]{x^{2}}`.
#[test]
fn should_keep_the_scripts_of_a_radicand_inside_the_radical() {
    let spans = vec![
        span("y", MMI, 11.96, 78.27, 5.71, 429.39),
        span("=", MR, 11.96, 87.73, 9.11, 429.39),
        span("p", "QTXDXT+CMEX10", 11.96, 100.80, 11.96, 439.37),
        span("3", "PXXQUV+CMR7", 6.97, 103.47, 3.97, 436.0),
        span("x", MMI, 11.96, 114.0, 6.65, 429.39),
        span("2", "PXXQUV+CMR7", 6.97, 121.0, 3.97, 433.5),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the equation is rewritten");
    assert_eq!(texts(&rewritten), ["$$y=\\sqrt[3]{x^{2}}$$"]);
}

/// Radical signs in a row: each inner radical stays inside the outer one's argument.
#[test]
fn should_nest_consecutive_radicals() {
    let spans = vec![
        span("y", MMI, 11.96, 78.27, 5.71, 429.39),
        span("=", MR, 11.96, 87.73, 9.11, 429.39),
        span("p", "QTXDXT+CMEX10", 11.96, 100.80, 11.96, 439.37),
        span("p", "QTXDXT+CMEX10", 11.96, 112.76, 11.96, 439.37),
        span("x", MMI, 11.96, 124.72, 6.65, 429.39),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the equation is rewritten");
    assert_eq!(texts(&rewritten), ["$$y=\\sqrt{\\sqrt{x}}$$"]);
}

/// A degree over the left edge of a wide radical is its degree.
#[test]
fn should_read_the_degree_of_a_wide_radical_by_its_left_edge() {
    let spans = vec![
        span("y", MMI, 11.96, 78.27, 5.71, 429.39),
        span("=", MR, 11.96, 87.73, 9.11, 429.39),
        span("q", "QTXDXT+CMEX10", 11.96, 100.8, 20.0, 439.37),
        span("3", "PXXQUV+CMR7", 6.97, 103.47, 3.97, 436.0),
        span("x", MMI, 11.96, 122.0, 6.65, 429.39),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the equation is rewritten");
    assert_eq!(texts(&rewritten), ["$$y=\\sqrt[3]{x}$$"]);
}

#[test]
fn should_take_a_radical_sign_only_from_the_extension_fonts() {
    use super::glyphs::is_radical_glyph;
    for (font, text) in [
        ("QTXDXT+CMEX10", "p"),
        ("CMEX7", "q"),
        ("ABCDEF+LMMathExtension10-Regular", "s"),
    ] {
        assert!(is_radical_glyph(font, text), "{font} {text}");
    }
    for (font, text) in [
        ("RRQMNM+CMMI12", "p"),
        ("MSBM10", "p"),
        ("CMR10", "p"),
        ("CMEX10", "P"),
        ("CMEX10", "pq"),
        ("CMEX10", "t"),
        ("CMEX10", "u"),
    ] {
        assert!(!is_radical_glyph(font, text), "{font} {text}");
    }
}

/// Gutenberg 36670 p140, exercise 10: two fractions joined by a `×` on the middle line, with
/// no relation to anchor the axis. The line of operators between the numerators and the
/// denominators is the axis, not the widest line.
#[test]
fn should_take_the_operator_line_between_two_fraction_rows_as_the_axis() {
    let cmr8 = "GFCZPI+CMR8";
    let cmr12 = "FQBHCU+CMR12";
    let mmi = "PDPVDU+CMMI12";
    let spans = vec![
        span("a", mmi, 11.96, 210.34, 6.14, 416.54),
        span("2", cmr8, 7.97, 216.49, 4.23, 420.1),
        span("\u{2212}", MSY12, 11.96, 223.88, 9.30, 416.54),
        span(" 100", cmr12, 11.96, 233.18, 20.21, 416.54),
        span("10.", "XULGOR+CMBX12", 11.96, 184.16, 17.19, 408.45),
        span("a", mmi, 11.96, 273.32, 6.14, 416.54),
        span(" \u{2212}", MSY12, 11.96, 279.47, 11.95, 416.54),
        span(" 3", cmr12, 11.96, 291.42, 8.51, 416.54),
        span("\u{d7}", MSY12, 11.96, 257.24, 9.30, 408.45),
        span(".", cmr12, 11.96, 304.05, 3.25, 408.45),
        span("a", mmi, 11.96, 216.20, 6.14, 400.25),
        span("2", cmr8, 7.97, 222.34, 4.23, 403.8),
        span("\u{2212}", MSY12, 11.96, 229.73, 9.30, 400.25),
        span(" 9", cmr12, 11.96, 239.03, 8.51, 400.25),
        span("a", mmi, 11.96, 270.39, 6.14, 400.25),
        span(" \u{2212}", MSY12, 11.96, 276.54, 11.95, 400.25),
        span(" 10", cmr12, 11.96, 288.49, 14.36, 400.25),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the exercise is rewritten");
    assert_eq!(
        texts(&rewritten),
        ["$$10.\\ \\frac{a^{2}-100}{a^{2}-9}\\times\\frac{a-3}{a-10}.$$"]
    );
}

/// A tall radical (`\bigg`, slot `r`) over a plain letter has no readable radicand: the group is
/// kept as source text, the sign read as `√`.
#[test]
fn should_read_a_tall_radical_over_a_letter_as_the_plain_group() {
    let spans = vec![
        span("y", MMI, 11.96, 78.27, 5.71, 429.39),
        span("=", MR, 11.96, 87.73, 9.11, 429.39),
        span("r", "QTXDXT+CMEX10", 11.96, 100.8, 11.96, 439.37),
        span("x", MMI, 11.96, 114.0, 6.65, 429.39),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the sign is renamed");
    assert_eq!(texts(&rewritten), ["y", "=", "√", "x"]);
}

/// An exponent that ends before the radical sign stays an exponent; one that reaches over the
/// sign is its degree, set on the glyph before it, and the group is read as main did.
#[test]
fn should_keep_an_exponent_that_ends_before_the_radical_sign() {
    let spans = vec![
        span("z", MMI, 11.96, 60.0, 5.5, 429.39),
        span("=", MR, 11.96, 68.0, 9.11, 429.39),
        span("x", MMI, 11.96, 80.0, 6.65, 429.39),
        span("2", "PXXQUV+CMR7", 6.97, 87.0, 3.97, 433.5),
        span("p", "QTXDXT+CMEX10", 11.96, 95.0, 11.96, 439.37),
        span("y", MMI, 11.96, 107.0, 5.71, 429.39),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the equation is rewritten");
    assert_eq!(texts(&rewritten), ["$$z=x^{2}\\sqrt{y}$$"]);
}

/// Gutenberg 33283 p84, `7x(5x-6) / (3 ∛(x-1)^4)`: the degree sits over the sign but hangs on
/// the coefficient `3` before it, so the radical cannot be read and main's group is kept.
#[test]
fn should_read_a_degree_hung_on_the_glyph_before_the_sign_as_the_plain_group() {
    let spans = vec![
        span("z", MMI, 11.96, 60.0, 5.5, 429.39),
        span("=", MR, 11.96, 68.0, 9.11, 429.39),
        span("3", MR, 11.96, 80.0, 5.85, 429.39),
        span("3", "PXXQUV+CMR7", 6.97, 86.0, 3.97, 436.0),
        span("p", "QTXDXT+CMEX10", 11.96, 88.0, 11.96, 439.37),
        span("y", MMI, 11.96, 102.0, 5.71, 429.39),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("main's reading of the group");
    assert_eq!(texts(&rewritten), ["$$z=3^{{}_{3}p}y$$"]);
}

/// `r = \sqrt{x^2+y^2}`: the radicand is not drawn, so the sum after its first term is read as
/// outside the sign and the group is kept as source text, the sign read as `√`.
#[test]
fn should_not_close_a_small_radical_after_the_first_term_of_its_radicand() {
    let spans = vec![
        span("r", MMI, 11.96, 60.0, 5.0, 429.39),
        span("=", MR, 11.96, 68.0, 9.11, 429.39),
        span("p", "QTXDXT+CMEX10", 11.96, 80.0, 11.96, 439.37),
        span("x", MMI, 11.96, 92.0, 6.65, 429.39),
        span("2", "PXXQUV+CMR7", 6.97, 99.0, 3.97, 433.5),
        span("+", MR, 11.96, 105.0, 9.11, 429.39),
        span("y", MMI, 11.96, 116.0, 5.71, 429.39),
        span("2", "PXXQUV+CMR7", 6.97, 122.0, 3.97, 433.5),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the sign is renamed");
    assert_eq!(texts(&rewritten), ["r", "=", "√", "x", "2", "+", "y", "2"]);
}

/// Gutenberg 33283 p161: a radical sign left as source text, beside prose and outside every
/// formula, reads `√`, not the letter of its slot (`= p .`).
#[test]
fn should_read_a_radical_sign_kept_as_source_text_as_the_sign() {
    let spans = vec![
        span("Hence", "TRYITZ+CMR12", 11.96, 20.0, 30.0, 429.39),
        span("=", MR, 11.96, 56.0, 9.11, 429.39),
        span("p", "QTXDXT+CMEX10", 11.96, 68.0, 11.96, 439.37),
        span("p ", "TRYITZ+CMR12", 11.96, 140.0, 8.0, 429.39),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the sign is renamed");
    assert_eq!(texts(&rewritten), ["Hence", "=", "√", "p "]);
}

/// A slot letter of an extension font that is not a radical sign keeps its text.
#[test]
fn should_leave_a_page_whose_extension_glyphs_are_not_radicals_untouched() {
    let spans = vec![
        span("Let", "TRYITZ+CMR12", 11.96, 60.0, 18.0, 429.39),
        span("P", "QTXDXT+CMEX10", 11.96, 90.0, 11.96, 429.39),
        span("hold", "TRYITZ+CMR12", 11.96, 120.0, 22.0, 429.39),
    ];
    assert!(rewrite_math_spans(&spans).is_none());
}

#[test]
fn should_not_trust_a_bare_or_empty_radical() {
    use super::radical_tex_is_sound;
    assert!(radical_tex_is_sound("y=\\sqrt[3]{x^{2}}", &[]));
    assert!(!radical_tex_is_sound("x^{\\sqrt}", &[]));
    assert!(!radical_tex_is_sound("y=\\sqrt{}", &[]));
    assert!(!radical_tex_is_sound("a\\sqrt", &[]));
}

/// The same exercise with the `×` set in the text font.
#[test]
fn should_take_a_text_font_times_between_two_fraction_rows_as_the_axis() {
    let cmr8 = "GFCZPI+CMR8";
    let cmr12 = "FQBHCU+CMR12";
    let mmi = "PDPVDU+CMMI12";
    let spans = vec![
        span("a", mmi, 11.96, 210.34, 6.14, 416.54),
        span("2", cmr8, 7.97, 216.49, 4.23, 420.1),
        span("\u{2212}", MSY12, 11.96, 223.88, 9.30, 416.54),
        span(" 100", cmr12, 11.96, 233.18, 20.21, 416.54),
        span("10.", "XULGOR+CMBX12", 11.96, 184.16, 17.19, 408.45),
        span("a", mmi, 11.96, 273.32, 6.14, 416.54),
        span(" \u{2212}", MSY12, 11.96, 279.47, 11.95, 416.54),
        span(" 3", cmr12, 11.96, 291.42, 8.51, 416.54),
        span("\u{d7}", cmr12, 11.96, 257.24, 9.30, 408.45),
        span(".", cmr12, 11.96, 304.05, 3.25, 408.45),
        span("a", mmi, 11.96, 216.20, 6.14, 400.25),
        span("2", cmr8, 7.97, 222.34, 4.23, 403.8),
        span("\u{2212}", MSY12, 11.96, 229.73, 9.30, 400.25),
        span(" 9", cmr12, 11.96, 239.03, 8.51, 400.25),
        span("a", mmi, 11.96, 270.39, 6.14, 400.25),
        span(" \u{2212}", MSY12, 11.96, 276.54, 11.95, 400.25),
        span(" 10", cmr12, 11.96, 288.49, 14.36, 400.25),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the exercise is rewritten");
    assert_eq!(
        texts(&rewritten),
        ["$$10.\\ \\frac{a^{2}-100}{a^{2}-9}\\times\\frac{a-3}{a-10}.$$"]
    );
}

/// A radical drawn over the glyph after it (2 pt overlap) stays in its formula.
#[test]
fn should_keep_a_radical_that_overlaps_the_glyph_after_it() {
    let spans = vec![
        span("y", MMI, 10.0, 0.0, 4.0, 100.0),
        span("=", MR, 10.0, 6.0, 4.0, 100.0),
        span("p", "QTXDXT+CMEX10", 10.0, 12.0, 10.0, 100.0),
        span("x", MMI, 10.0, 20.0, 6.0, 100.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the equation is rewritten");
    assert_eq!(texts(&rewritten), ["$$y=\\sqrt{x}$$"]);
}

/// A script beside a tall sign is not its argument: the fraction is, with the script in it.
#[test]
fn should_not_take_a_script_as_the_argument_of_a_tall_radical() {
    let spans = vec![
        span("y", MMI, 10.0, 0.0, 4.0, 100.0),
        span("=", MR, 10.0, 6.0, 4.0, 100.0),
        span("r", "QTXDXT+CMEX10", 10.0, 12.0, 10.0, 100.0),
        span("t", MMI, 5.0, 19.0, 3.0, 106.0),
        span("a", MMI, 10.0, 24.0, 6.0, 106.0),
        span("b", MMI, 10.0, 24.0, 6.0, 94.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the equation is rewritten");
    assert_eq!(texts(&rewritten), ["$$y=\\sqrt{\\frac{ta}{b}}$$"]);
}

/// The same exercise with a `÷` in the text font.
#[test]
fn should_take_a_text_font_division_between_two_fraction_rows_as_the_axis() {
    let cmr8 = "GFCZPI+CMR8";
    let cmr12 = "FQBHCU+CMR12";
    let mmi = "PDPVDU+CMMI12";
    let spans = vec![
        span("a", mmi, 11.96, 210.34, 6.14, 416.54),
        span("2", cmr8, 7.97, 216.49, 4.23, 420.1),
        span("\u{2212}", MSY12, 11.96, 223.88, 9.30, 416.54),
        span(" 100", cmr12, 11.96, 233.18, 20.21, 416.54),
        span("10.", "XULGOR+CMBX12", 11.96, 184.16, 17.19, 408.45),
        span("a", mmi, 11.96, 273.32, 6.14, 416.54),
        span(" \u{2212}", MSY12, 11.96, 279.47, 11.95, 416.54),
        span(" 3", cmr12, 11.96, 291.42, 8.51, 416.54),
        span("\u{f7}", cmr12, 11.96, 257.24, 9.30, 408.45),
        span(".", cmr12, 11.96, 304.05, 3.25, 408.45),
        span("a", mmi, 11.96, 216.20, 6.14, 400.25),
        span("2", cmr8, 7.97, 222.34, 4.23, 403.8),
        span("\u{2212}", MSY12, 11.96, 229.73, 9.30, 400.25),
        span(" 9", cmr12, 11.96, 239.03, 8.51, 400.25),
        span("a", mmi, 11.96, 270.39, 6.14, 400.25),
        span(" \u{2212}", MSY12, 11.96, 276.54, 11.95, 400.25),
        span(" 10", cmr12, 11.96, 288.49, 14.36, 400.25),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the exercise is rewritten");
    assert_eq!(
        texts(&rewritten),
        ["$$10.\\ \\frac{a^{2}-100}{a^{2}-9}\\div\\frac{a-3}{a-10}.$$"]
    );
}

/// `\sqrt{2.5}`: the decimal point is a span of its own, so a radicand `2` followed by `.5` is
/// not closed before the point; main's reading is kept.
#[test]
fn should_not_close_a_radicand_before_a_decimal_point() {
    let spans = vec![
        span("y", MMI, 11.96, 60.0, 5.71, 429.39),
        span("=", MR, 11.96, 68.0, 9.11, 429.39),
        span("p", "QTXDXT+CMEX10", 11.96, 80.0, 11.96, 439.37),
        span("2", MR, 11.96, 92.0, 5.85, 429.39),
        span(".", MMI, 11.96, 98.0, 3.25, 429.39),
        span("5", MR, 11.96, 102.0, 5.85, 429.39),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the sign is renamed");
    assert_eq!(texts(&rewritten), ["y", "=", "√", "2", ".", "5"]);
}

/// A script that belongs to a tall sign, ending before the fraction, is not the fraction's
/// numerator: the sign is read as main did, the letter `r` with its script.
#[test]
fn should_not_read_a_tall_sign_that_carries_its_own_script() {
    let spans = vec![
        span("y", MMI, 10.0, 0.0, 4.0, 100.0),
        span("=", MR, 10.0, 6.0, 4.0, 100.0),
        span("r", "QTXDXT+CMEX10", 10.0, 12.0, 10.0, 100.0),
        span("t", MMI, 5.0, 12.0, 4.0, 106.0),
        span("a", MMI, 10.0, 24.0, 6.0, 106.0),
        span("b", MMI, 10.0, 24.0, 6.0, 94.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("main's reading of the group");
    assert_eq!(texts(&rewritten), ["$$y=r^{t}\\frac{a}{b}$$"]);
}

#[test]
fn should_count_the_degree_pieces_over_a_sign_from_its_members() {
    use super::{Class, Piece, radical_tex_is_sound};
    let sign_span = span("p", "QTXDXT+CMEX10", 12.0, 100.0, 12.0, 439.0);
    let degree_span = span("3", "PXXQUV+CMR7", 7.0, 102.0, 4.0, 436.0);
    let sign = Piece::new(0, &sign_span, 439.0).expect("the sign is a piece");
    let degree = Piece::new(1, &degree_span, 436.0).expect("the degree is a piece");
    assert!(matches!(degree.class, Class::Neutral | Class::Math(_)));
    let members = [&sign, &degree];
    assert!(radical_tex_is_sound("\\sqrt[3]{x}", &members));
    assert!(!radical_tex_is_sound("3^{3}\\sqrt{x}", &members));
}

/// Gutenberg 33283 p139, exercise (15): the problem label and the full stop after the fraction
/// sit level with its bar, so that line is the axis and the rows above and below it are the
/// numerator and denominator, not a line hung on the numerator as a subscript (`{}_{(15)}`).
#[test]
fn should_take_a_problem_label_level_with_a_fraction_bar_as_the_axis() {
    const SUP: &str = "PSEHXM+CMR8";
    let spans = vec![
        span("3", MR, 11.96, 94.64, 5.85, 527.64),
        span("x", MMI, 11.96, 100.50, 6.65, 527.64),
        span("2", SUP, 7.97, 107.15, 4.23, 531.75),
        span("+ 2", MR, 11.96, 114.54, 17.61, 527.64),
        span("x", MMI, 11.96, 132.15, 6.65, 527.64),
        span("+ 1", MR, 11.96, 141.46, 17.61, 527.64),
        span("(15)", MR, 11.96, 47.71, 20.81, 519.55),
        span(". ", MR, 11.96, 179.35, 6.24, 519.55),
        span("(", MR, 11.96, 75.57, 4.55, 511.35),
        span("x", MMI, 11.96, 80.12, 6.65, 511.35),
        span("+ 2)(", MR, 11.96, 89.43, 26.72, 511.35),
        span("x", MMI, 11.96, 116.15, 6.65, 511.35),
        span("2", SUP, 7.97, 122.80, 4.23, 515.46),
        span("+", MR, 11.96, 130.19, 9.11, 511.35),
        span("x", MMI, 11.96, 141.95, 6.65, 511.35),
        span("+ 1)", MR, 11.96, 151.26, 22.16, 511.35),
        span("2", SUP, 7.97, 173.42, 4.23, 515.46),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the exercise is rewritten");
    assert_eq!(
        texts(&rewritten),
        ["$$(15)\\frac{3x^{2}+2x+1}{(x+2)(x^{2}+x+1)^{2}}.$$"]
    );
}

/// Gutenberg 33283 p139, exercise (18), whose numerator `x^2` stands too far off to join: the
/// label is no script of the denominator (`{}^{(18)}(x^{3}-8)(x-2)^{.}`), so the group is kept
/// as its source text.
#[test]
fn should_not_hang_a_problem_label_on_a_formula_as_a_script() {
    const SUP: &str = "PSEHXM+CMR8";
    let spans = vec![
        span("(18)", MR, 11.96, 232.69, 20.81, 477.56),
        span(".", MR, 11.96, 338.92, 3.25, 477.56),
        span("(", MR, 11.96, 260.55, 4.55, 469.36),
        span("x", MMI, 11.96, 265.10, 6.65, 469.36),
        span("3", SUP, 7.97, 271.75, 4.23, 473.47),
        span("−", "CLCCHF+CMSY10", 11.96, 279.14, 9.30, 469.36),
        span("8)(", MR, 11.96, 291.10, 14.96, 469.36),
        span("x", MMI, 11.96, 306.05, 6.65, 469.36),
        span("−", "CLCCHF+CMSY10", 11.96, 315.36, 9.30, 469.36),
        span("2)", MR, 11.96, 327.32, 10.41, 469.36),
    ];
    assert_eq!(
        rewrite_math_spans(&spans).map(|rewritten| texts(&rewritten).join(" ")),
        None
    );
}

/// Gutenberg 36670 p106, exercises 12 and 13 set one per line: the exponent of `(a-5b)` sits
/// within a limit's reach under the `)` of the line above, but it scripts the `)` of its own
/// line, so neither line takes it as a subscript (`(a+3b)_{2}^{2}`, `(a-5b)-9c^{2}`).
#[test]
fn should_leave_the_exponent_of_the_line_below_to_that_line() {
    const BX: &str = "XULGOR+CMBX12";
    const R12: &str = "FQBHCU+CMR12";
    const SY: &str = "LKAHCF+CMSY10";
    const SUP: &str = "GFCZPI+CMR8";
    let line = |label: &str, inner: &str, tail: &str, base: f32| {
        vec![
            span(label, BX, 11.96, 184.16, 13.19, base),
            span(" (", R12, 11.96, 201.34, 12.36, base),
            span("a", MMI, 11.96, 213.70, 6.14, base),
            span(inner, R12, 11.96, 219.85, 20.27, base),
            span("b", MMI, 11.96, 240.12, 4.98, base),
            span(")", R12, 11.96, 245.09, 4.55, base),
            span("2", SUP, 7.97, 249.65, 4.23, base + 4.11),
            span("−", SY, 11.96, 257.04, 9.30, base),
            span(tail, R12, 11.96, 266.33, 14.36, base),
            span("c", MMI, 11.96, 280.69, 5.04, base),
            span("2", SUP, 7.97, 285.73, 4.23, base + 4.11),
            span(".", R12, 11.96, 290.47, 3.25, base),
        ]
    };
    let mut spans = line("12.", " + 3", " 16", 202.06);
    spans.extend(line("13.", " − 5", " 9", 180.94));
    let rewritten = rewrite_math_spans(&spans).expect("both exercises are rewritten");
    let mut formulas = texts(&rewritten);
    formulas.sort_unstable();
    assert_eq!(
        formulas,
        ["$$12.\\ (a+3b)^{2}-16c^{2}.$$", "$$13.\\ (a-5b)^{2}-9c^{2}.$$"]
    );
}

/// arXiv 2405.00569 p9, `\alpha + 2^2\beta = \frac{a}{16} + \frac{13b}{80} + \frac{29c}{80}`: the `c` of
/// the last numerator stays in its fraction, though the line above it would take it as a
/// script.
#[test]
fn should_not_publish_a_formula_that_leaves_out_a_glyph_on_its_own_row() {
    const R7: &str = "AHUVMQ+CMR7";
    const MI7: &str = "VAYNGT+CMMI7";
    const R10: &str = "YBENFD+CMR10";
    const MI10: &str = "VMGGEI+CMMI10";
    let spans = vec![
        span("1 + 2", R10, 9.96, 250.61, 22.13, 394.38),
        span("α", MI10, 9.96, 272.74, 6.37, 394.38),
        span("+ 2", R10, 9.96, 281.37, 14.94, 394.38),
        span("β", MI10, 9.96, 296.31, 5.63, 394.38),
        span("=", R10, 9.96, 305.24, 7.75, 394.38),
        span("a", MI10, 9.96, 315.76, 5.27, 394.38),
        span("+", R10, 9.96, 323.24, 7.75, 394.38),
        span("b", MI10, 9.96, 333.20, 4.28, 394.38),
        span("+", R10, 9.96, 339.69, 7.75, 394.38),
        span("c,", MI10, 9.96, 349.65, 7.08, 394.38),
        span("b", MI7, 6.97, 329.73, 3.50, 383.96),
        span("c", MI7, 6.97, 355.75, 3.56, 383.96),
        span("α", MI10, 9.96, 250.61, 6.37, 380.04),
        span("+ 2", R10, 9.96, 259.23, 14.94, 380.04),
        span("2", R7, 6.97, 274.17, 3.97, 383.65),
        span("β", MI10, 9.96, 278.64, 5.63, 380.04),
        span("=", R10, 9.96, 287.57, 7.75, 380.04),
        span("a", MI7, 6.97, 301.09, 4.32, 383.96),
        span("+", R10, 9.96, 310.63, 7.75, 380.04),
        span("13", R7, 6.97, 321.79, 7.94, 383.96),
        span("+", R10, 9.96, 336.65, 7.75, 380.04),
        span("29", R7, 6.97, 347.81, 7.94, 383.96),
        span(".", MI10, 9.96, 360.51, 2.77, 380.04),
        span("16", R7, 6.97, 299.28, 7.94, 376.60),
        span("80", R7, 6.97, 323.54, 7.94, 376.60),
        span("80", R7, 6.97, 349.59, 7.94, 376.60),
    ];
    let rewritten = rewrite_math_spans(&spans).unwrap_or_else(|| spans.clone());
    let joined = texts(&rewritten).join(" ");
    assert!(joined.contains("\\frac{29c}{80}"), "{joined}");
}

/// Gutenberg 38769 p281, `x = \xi` *if* `\phi'(\xi) = 0, \phi'(x) > 0`: the prose word between
/// the two formulas is no part of either, and the row is split at it rather than published as one
/// formula that spliced across the word.
#[test]
fn should_not_publish_a_formula_spanning_a_prose_word_on_its_row() {
    const MI: &str = "UNNLJI+CMMI12";
    const R12: &str = "GPFYFA+CMR12";
    const TI: &str = "IRKERU+CMTI12";
    const SY8: &str = "EUUOAW+CMSY8";
    let spans = vec![
        span("there will certainly be a maximum at", TI, 11.96, 49.84, 187.89, 159.71),
        span("x", MI, 11.96, 241.94, 6.65, 159.71),
        span("=", R12, 11.96, 251.98, 9.11, 159.71),
        span("ξ", MI, 11.96, 264.46, 5.11, 159.71),
        span("if", TI, 11.96, 274.37, 7.17, 159.71),
        span("ϕ", MI, 11.96, 285.76, 6.93, 159.71),
        span("′", SY8, 7.97, 292.68, 2.30, 164.05),
        span("(", R12, 11.96, 295.48, 4.55, 159.71),
        span("ξ", MI, 11.96, 300.03, 5.11, 159.71),
        span(") = 0", R12, 11.96, 305.72, 26.27, 159.71),
        span(",", TI, 11.96, 331.99, 3.59, 159.71),
        span("ϕ", MI, 11.96, 339.80, 6.93, 159.71),
        span("′", SY8, 7.97, 346.73, 2.30, 164.05),
        span("(", R12, 11.96, 349.53, 4.55, 159.71),
        span("x", MI, 11.96, 354.08, 6.65, 159.71),
        span(")", R12, 11.96, 360.73, 4.55, 159.71),
        span(">", MI, 11.96, 368.66, 9.11, 159.71),
        span("0", R12, 11.96, 381.15, 5.85, 159.71),
        span("for all values of", TI, 11.96, 9.00, 83.19, 145.26),
        span("x", MI, 11.96, 97.45, 6.65, 145.26),
        span("less than but near to", TI, 11.96, 109.37, 109.07, 145.26),
        span("ξ", MI, 11.96, 223.70, 5.11, 145.26),
        span(", and", TI, 11.96, 229.39, 27.65, 145.26),
        span("ϕ", MI, 11.96, 262.30, 6.93, 145.26),
        span("′", SY8, 7.97, 269.23, 2.30, 149.60),
        span("(", R12, 11.96, 272.03, 4.55, 145.26),
        span("x", MI, 11.96, 276.58, 6.65, 145.26),
        span(")", R12, 11.96, 283.23, 4.55, 145.26),
        span("<", MI, 11.96, 293.10, 9.11, 145.26),
        span("0", R12, 11.96, 307.52, 5.85, 145.26),
        span("for all values", TI, 11.96, 318.64, 68.35, 145.26),
    ];
    let rewritten = rewrite_math_spans(&spans).unwrap_or_else(|| spans.clone());
    let formulas = texts(&rewritten);
    assert!(formulas.contains(&"$\\phi'(\\xi)=0,\\phi'(x)>0$"), "{formulas:?}");
    for formula in formulas.iter().filter(|text| text.starts_with('$')) {
        assert!(!formula.contains("if"), "{formula}");
    }
}

/// A formula over `spans`, each member at its own baseline, for the reliability checks.
fn formula_of<'a>(spans: &'a [TextSpan], tex: &str) -> super::Formula<'a> {
    let members: Vec<super::Piece<'a>> = spans
        .iter()
        .enumerate()
        .filter_map(|(index, span)| super::Piece::new(index, span, span.bbox.y))
        .collect();
    super::Formula {
        x0: members.iter().map(|piece| piece.x0).fold(f32::INFINITY, f32::min),
        x1: members.iter().map(|piece| piece.x1).fold(f32::NEG_INFINITY, f32::max),
        base: members[0].base,
        size: members.iter().map(|piece| piece.size).fold(0.0, f32::max),
        anchor_span: 0,
        display: true,
        tex: tex.to_owned(),
        closers: None,
        openers: None,
        members,
    }
}

/// arXiv 2312.13591 p8, `3409.2^{+0.3}_{-1.0}`: the `.3` of the exponent, a text-font glyph left
/// out of the formula, continues its member `+0`, so `^{+0}` would publish a wrong number; the
/// formula's base-less `{}_{V}` does not exempt it.
#[test]
fn should_not_publish_an_exponent_whose_next_glyph_was_left_out() {
    const R7: &str = "AHUVMQ+CMR7";
    let spans = [
        span("3409.2", MR, 9.96, 100.0, 27.0, 400.0),
        span("+0", R7, 6.97, 127.5, 7.0, 403.6),
        span("−1.0", R7, 6.97, 127.5, 11.0, 397.5),
        span(".3", R7, 6.97, 134.6, 5.0, 403.6),
    ];
    let formula = formula_of(&spans[..3], "3409.2_{-1.0}^{+0}{}_{V}");
    let pieces: Vec<super::Piece<'_>> = spans
        .iter()
        .enumerate()
        .filter_map(|(index, span)| super::Piece::new(index, span, span.bbox.y))
        .collect();
    assert!(!super::reliability::holds_every_glyph_inside(&formula, &pieces));
}

/// Gutenberg 33283 p84: the numerators `1` and `3a^2` of two fractions share a row with
/// nothing between them, so the row is not one formula `13a^{2}`; `x = 1` is.
#[test]
fn should_not_read_two_glyphs_apart_on_a_row_as_one_formula() {
    let apart = [
        span("1", MR, 11.96, 100.0, 5.85, 400.0),
        span("3", MR, 11.96, 170.0, 5.85, 400.0),
        span("a", MMI, 11.96, 175.9, 6.14, 400.0),
    ];
    assert!(super::reliability::juxtaposes_apart_glyphs(&formula_of(&apart, "13a")));
    let related = [
        span("x", MMI, 11.96, 100.0, 6.65, 400.0),
        span("=", MR, 11.96, 140.0, 9.11, 400.0),
        span("1", MR, 11.96, 180.0, 5.85, 400.0),
    ];
    assert!(!super::reliability::juxtaposes_apart_glyphs(&formula_of(
        &related, "x=1"
    )));
}

/// Gutenberg 36670 p106, exercise 14: the label `14.` before the coefficient `16` would read as
/// the decimal `14.16`, so a space keeps it apart.
#[test]
fn should_keep_a_problem_label_apart_from_a_leading_coefficient() {
    let spans = vec![
        span("14.", "XULGOR+CMBX12", 11.96, 184.16, 13.19, 400.0),
        span(" 16", MR, 11.96, 201.34, 12.36, 400.0),
        span("c", MMI, 11.96, 213.70, 5.04, 400.0),
        span("2", "GFCZPI+CMR8", 7.97, 218.74, 4.23, 404.11),
        span(".", MR, 11.96, 223.5, 3.25, 400.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the exercise is rewritten");
    assert_eq!(texts(&rewritten), ["$$14.\\ 16c^{2}.$$"]);
}

/// Gutenberg 36670 p106, `Therefore (x + 3y)^2`: the opening bracket ends the prose span before
/// the formula, which takes it, so the TeX holds both brackets.
#[test]
fn should_take_the_opening_bracket_from_the_prose_before_an_inline_formula() {
    let spans = vec![
        span("Therefore (", MR, 11.96, 40.0, 54.0, 400.0),
        span("x", MMI, 11.96, 94.5, 6.65, 400.0),
        span(" + 3", MR, 11.96, 101.2, 20.0, 400.0),
        span("y", MMI, 11.96, 121.2, 5.85, 400.0),
        span(")", MR, 11.96, 127.1, 4.55, 400.0),
        span("2", "GFCZPI+CMR8", 7.97, 131.7, 4.23, 404.11),
        span(" is the square", MR, 11.96, 140.0, 70.0, 400.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the formula is rewritten");
    let text = texts(&rewritten).join("|");
    assert!(text.contains("$(x+3y)^{2}$"), "{text}");
    assert!(
        text.starts_with("Therefore|") || text.starts_with("Therefore |"),
        "{text}"
    );
}

/// A two-line display with its equation number centred between the lines, set level with
/// neither: the lines are not a numerator and denominator, so no fraction is read.
#[test]
fn should_not_read_a_display_beside_a_centred_equation_number_as_a_fraction() {
    let spans = vec![
        span("(4)", MR, 11.96, 78.0, 18.0, 410.0),
        span("a", MMI, 11.96, 100.0, 6.14, 420.0),
        span("+", MR, 11.96, 110.0, 9.11, 420.0),
        span("b", MMI, 11.96, 123.0, 5.0, 420.0),
        span("+", MR, 11.96, 132.0, 9.11, 420.0),
        span("c", MMI, 11.96, 145.0, 5.0, 420.0),
        span("+", MR, 11.96, 154.0, 9.11, 420.0),
        span("d", MMI, 11.96, 167.0, 6.0, 420.0),
        span("e", MMI, 11.96, 100.0, 5.5, 400.0),
        span("+", MR, 11.96, 110.0, 9.11, 400.0),
        span("f", MMI, 11.96, 123.0, 5.0, 400.0),
        span(".", MR, 11.96, 180.0, 3.25, 410.0),
    ];
    let joined = rewrite_math_spans(&spans)
        .map(|rewritten| texts(&rewritten).join(" "))
        .unwrap_or_default();
    assert!(!joined.contains("\\frac"), "{joined}");
}

/// One prose span lends its `)` to the formula before it and its `(` to the one after it
/// (`(x^2) and (y^3)`): each formula takes its own bracket once and the prose keeps ` and `.
#[test]
fn should_lend_each_bracket_of_one_prose_span_once() {
    let spans = vec![
        span("Take", MR, 11.96, 30.0, 25.0, 400.0),
        span("(", MR, 11.96, 60.0, 4.55, 400.0),
        span("x", MMI, 11.96, 64.6, 6.65, 400.0),
        span("2", "GFCZPI+CMR8", 7.97, 71.3, 4.23, 404.11),
        span(") and (", MR, 11.96, 75.9, 34.0, 400.0),
        span("y", MMI, 11.96, 110.4, 5.85, 400.0),
        span("3", "GFCZPI+CMR8", 7.97, 116.3, 4.23, 404.11),
        span(")", MR, 11.96, 120.9, 4.55, 400.0),
        span(" here", MR, 11.96, 126.0, 25.0, 400.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the formulas are rewritten");
    let text = texts(&rewritten).concat();
    assert_eq!(text.matches('(').count(), 2, "{text}");
    assert_eq!(text.matches(')').count(), 2, "{text}");
    assert!(text.contains("$(x^{2})$") && text.contains("$(y^{3})$"), "{text}");
}

/// A decimal split across two touching spans (`3.` and `14`) is no label: it stays one number.
#[test]
fn should_not_set_apart_a_decimal_split_across_touching_spans() {
    let spans = vec![
        span("3.", MR, 11.96, 100.0, 9.0, 400.0),
        span("14", MR, 11.96, 109.0, 11.7, 400.0),
        span("x", MMI, 11.96, 120.7, 6.65, 400.0),
        span("2", "GFCZPI+CMR8", 7.97, 127.4, 4.23, 404.11),
    ];
    let joined = rewrite_math_spans(&spans)
        .map(|rewritten| texts(&rewritten).concat())
        .unwrap_or_default();
    assert!(!joined.contains("\\ "), "{joined}");
}

/// arXiv 2312.13591 p8, two masses set one over the other, `3409.2^{+0.3}_{-1.0}` and
/// `3409.0^{+0.7}_{-3.6}`: the `.3` after the `+0` of the upper exponent, drawn in another font,
/// belongs to that exponent, not to the lower row, so each mass keeps both of its scripts whole.
#[test]
fn should_keep_each_stacked_mass_with_its_own_whole_scripts() {
    let Some((_, rewritten)) = fixture_page("pdf/regression_pages/arxiv-2312.13591v2-p8.pdf", 0) else {
        return;
    };
    let rewritten = rewritten.expect("the page sets math");
    let formulas = texts(&rewritten);
    for (mass, up, down) in [
        ("3409.2", "^{+0.3}", "_{-1.0}"),
        ("3409.0", "^{+0.7}", "_{-3.6}"),
        ("3356.0", "^{+3.7}", "_{-7.6}"),
        ("3359.7", "^{+1.3}", "_{-6.6}"),
    ] {
        assert!(
            formulas
                .iter()
                .any(|text| text.contains(mass) && text.contains(up) && text.contains(down)),
            "{mass}{down}{up} is not whole in {formulas:?}"
        );
    }
}

/// The other half of `+0.3`: a formula holding the `.3` of an exponent whose `+0`, to its left,
/// it left out continues that number, so it is not published either way round.
#[test]
fn should_not_publish_an_exponent_whose_glyph_before_was_left_out() {
    const R7: &str = "AHUVMQ+CMR7";
    let spans = [
        span("3409.2", MR, 9.96, 100.0, 27.0, 400.0),
        span(".", "CMMI6", 6.97, 134.6, 2.27, 403.6),
        span("3", R7, 6.97, 136.9, 3.65, 403.6),
        span("+0", R7, 6.97, 127.5, 7.0, 403.6),
    ];
    let formula = formula_of(&spans[..3], "3409.2^{.3}");
    let pieces: Vec<super::Piece<'_>> = spans
        .iter()
        .enumerate()
        .filter_map(|(index, span)| super::Piece::new(index, span, span.bbox.y))
        .collect();
    assert!(!super::reliability::holds_every_glyph_inside(&formula, &pieces));
}

/// A span that lends its only character, an opening bracket, to the formula after it is removed
/// whole, and the formula's left edge moves to the bracket.
#[test]
fn should_remove_a_span_that_lends_its_only_character_and_widen_the_formula_to_it() {
    let lent = span("(", MR, 11.96, 90.0, 4.55, 400.0);
    let trimmed = super::trim_trailing_chars(&lent, 1).expect("the bracket is lent");
    assert_eq!(trimmed.text, "");
    assert_eq!(trimmed.bbox.width, 0.0);
    let spans = vec![
        span("Take", MR, 11.96, 60.0, 25.0, 400.0),
        span("(", MR, 11.96, 90.0, 4.55, 400.0),
        span("x", MMI, 11.96, 94.6, 6.65, 400.0),
        span("2", "GFCZPI+CMR8", 7.97, 101.3, 4.23, 404.11),
        span(")", MR, 11.96, 105.9, 4.55, 400.0),
        span(" here", MR, 11.96, 111.0, 25.0, 400.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the formula is rewritten");
    let formula = rewritten
        .iter()
        .find(|piece| piece.text.starts_with('$'))
        .expect("a formula");
    assert_eq!(formula.text, "$(x^{2})$");
    assert!(formula.bbox.x <= 90.0 + 4.55, "{}", formula.bbox.x);
}

/// A unit's own subscript set right after the exponent of the row below it is no piece of that
/// exponent: it scripts its own base more closely than it touches the exponent, so the chain of
/// the other row's scripts leaves it to the unit.
#[test]
fn should_keep_a_units_own_subscript_beside_the_exponent_of_another_row() {
    const R6: &str = "CMR6";
    let spans = [
        span("y", MMI, 11.96, 101.5, 2.0, 418.0),
        span("1", R6, 7.97, 103.5, 4.0, 414.11),
        span("=", MR, 11.96, 114.0, 9.11, 418.0),
        span("x", MMI, 11.96, 88.0, 6.6, 410.0),
        span("23", R6, 7.97, 94.6, 6.0, 414.11),
        span("=", MR, 11.96, 114.0, 9.11, 410.0),
    ];
    let pieces: Vec<super::Piece<'_>> = spans
        .iter()
        .enumerate()
        .filter_map(|(index, span)| super::Piece::new(index, span, span.bbox.y))
        .collect();
    let remaining: Vec<&super::Piece<'_>> = pieces.iter().collect();
    let unit: std::collections::HashSet<usize> = [0, 2].into_iter().collect();
    let others = super::scripts_of_other_rows(&remaining, &unit, 11.96);
    assert!(others.contains(&4), "the exponent of x belongs to its row: {others:?}");
    assert!(!others.contains(&1), "the subscript of y stays with y: {others:?}");
}

/// A unit's own subscript within reach of the other row's glyph is no script of that row when it
/// touches its own base more closely.
#[test]
fn should_keep_a_units_own_subscript_that_also_reaches_the_other_row() {
    const R6: &str = "CMR6";
    let spans = [
        span("y", MMI, 11.96, 100.0, 6.0, 418.0),
        span("1", R6, 7.97, 106.0, 4.0, 414.11),
        span("=", MR, 11.96, 114.0, 9.11, 418.0),
        span("x", MMI, 11.96, 93.0, 6.6, 410.0),
        span("=", MR, 11.96, 114.0, 9.11, 410.0),
    ];
    let pieces: Vec<super::Piece<'_>> = spans
        .iter()
        .enumerate()
        .filter_map(|(index, span)| super::Piece::new(index, span, span.bbox.y))
        .collect();
    let remaining: Vec<&super::Piece<'_>> = pieces.iter().collect();
    let unit: std::collections::HashSet<usize> = [0, 2].into_iter().collect();
    let others = super::scripts_of_other_rows(&remaining, &unit, 11.96);
    assert!(!others.contains(&1), "the subscript of y stays with y: {others:?}");
}

/// PLOS Comp. Biol. 1010783 p4, `x(t) ∈ R_+^{n_x}`: the text font draws the `+` of `R` as `þ`,
/// lowered under the exponent `n_x`. A formula without it would print `R^{n_x}` and leave the `þ`
/// to land elsewhere, so the group stays as its source spans, and `R` keeps its script without a
/// space between them.
#[test]
fn should_not_publish_a_formula_that_drops_a_text_font_script_from_its_extent() {
    const MINION: &str = "CRORKF+MinionPro-Regular";
    let spans = vec![
        span("∈", "CMSY10", 9.0, 275.13, 6.56, 260.0),
        span("R", "MSBM10", 9.0, 284.49, 7.22, 260.0),
        span("n", "CMMI7", 6.0, 291.69, 3.19, 264.9),
        span("þ", MINION, 6.0, 291.69, 4.62, 258.1),
        span("x", "CMMI5", 5.0, 294.92, 2.36, 263.7),
        span("is the vector", MINION, 9.0, 300.47, 48.0, 260.0),
    ];
    let rewritten = rewrite_math_spans(&spans).unwrap_or_else(|| spans.clone());
    let joined = texts(&rewritten).join("|");
    assert!(!joined.contains('$'), "{joined}");
    assert!(texts(&rewritten).contains(&"R"), "{joined}");
    assert!(texts(&rewritten).contains(&"þ"), "{joined}");
}

/// arXiv 2305.08917 p2, `H^{(g),des}_{⟨xy⟩,f}`: `des` is set in a text font after the math script
/// `(g),`, so the exponent holds it as upright text rather than printing it before the formula.
#[test]
fn should_take_a_text_font_word_that_continues_a_script_into_the_exponent() {
    const R7: &str = "CMR7";
    let spans = vec![
        span("H", "CMMI10", 9.96, 100.0, 8.3, 300.0),
        span("(g),", R7, 6.97, 108.6, 10.0, 303.6),
        span("des", R7, 6.97, 118.7, 11.0, 303.6),
        span("=", "CMR10", 9.96, 133.0, 7.75, 300.0),
        span("t", "CMMI10", 9.96, 143.5, 3.6, 300.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("a formula");
    let joined = texts(&rewritten).join("|");
    assert!(joined.contains("H^{(g),\\mathrm{des}}=t"), "{joined}");
    assert!(!joined.contains("des|"), "{joined}");
}

/// Gutenberg 38769 p74, `the m^{th} degree`: a lone math letter in prose keeps its text-font
/// superscript as the source spans' markup; taking it would rewrite the line around it.
#[test]
fn should_leave_a_text_font_script_of_a_lone_math_letter_in_prose() {
    let spans = vec![
        span("the", MR, 11.96, 60.0, 16.0, 500.0),
        span("m", MMI, 11.96, 80.0, 10.5, 500.0),
        span("th", "CMR8", 7.97, 90.6, 7.5, 504.3),
        span("degree in", MR, 11.96, 101.0, 48.0, 500.0),
    ];
    let rewritten = rewrite_math_spans(&spans).unwrap_or_else(|| spans.clone());
    assert!(!texts(&rewritten).join("|").contains('$'), "{:?}", texts(&rewritten));
}

/// Algebra (Gallier) p1555, `θ^{+} = u_{k^{-}}/γ^{j^{+}}_{k^{-}} ≥ 0,` as drawn (pt, y up): the `−` of
/// `u`'s index `k` is raised from `k` to 0.3 pt over the axis, a script of the script, not an
/// operator after the subscript.
#[test]
fn should_hang_a_script_raised_from_a_lowered_index_on_that_index() {
    let y = |top_down: f32| 792.0 - top_down;
    let spans = vec![
        span("θ", "CMMI12", 11.96, 258.50, 5.46, y(170.67)),
        span("+", "CMR8", 7.97, 264.28, 6.59, y(165.73)),
        span("=", "CMR12", 11.96, 274.69, 9.11, y(170.67)),
        span("u", "CMMI12", 11.96, 287.10, 6.67, y(170.67)),
        span("k", "CMMI8", 7.97, 293.78, 4.41, y(172.64)),
        span("−", "CMSY6", 5.98, 298.40, 5.76, y(170.37)),
        span("/γ", "CMMI12", 11.96, 305.15, 11.93, y(170.67)),
        span("j", "CMMI8", 7.97, 317.73, 3.42, y(165.00)),
        span("+", "CMR6", 5.98, 321.61, 5.59, y(162.19)),
        span("k", "CMMI8", 7.97, 317.08, 4.40, y(174.55)),
        span("−", "CMSY6", 5.98, 321.70, 5.76, y(172.28)),
        span("≥", "CMSY10", 11.96, 331.77, 9.30, y(170.67)),
        span("0", "CMR12", 11.96, 344.39, 5.86, y(170.67)),
        span(",", "CMMI12", 11.96, 350.24, 3.26, y(170.67)),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("a formula");
    assert_eq!(
        texts(&rewritten),
        ["$$\\theta^{+}=u_{k^{-}}/\\gamma_{k^{-}}^{j^{+}}\\geq0,$$"]
    );
}

/// Algebra (Gallier) p1555, `and again, c_i − c_{K^{+}}γ^i_{K^{+}} ≤ 0.`: the `+` of the first `K`
/// is raised to 0.3 pt over the axis, so it scripts `K` rather than adding `γ` to `c_K`.
#[test]
fn should_keep_the_plus_of_a_lowered_index_in_that_index() {
    let y = |top_down: f32| 792.0 - top_down;
    let spans = vec![
        span("and again,", "CMR12", 11.96, 72.00, 52.34, y(135.31)),
        span("c", "CMMI12", 11.96, 127.42, 5.04, y(135.31)),
        span("i", "CMMI8", 7.97, 132.46, 2.89, y(137.11)),
        span("−", "CMSY10", 11.96, 136.45, 9.30, y(135.31)),
        span("c", "CMMI12", 11.96, 146.36, 5.03, y(135.31)),
        span("K", "CMMI8", 7.97, 151.39, 7.14, y(137.29)),
        span("+", "CMR6", 5.98, 159.10, 5.59, y(135.02)),
        span("γ", "CMMI12", 11.96, 165.68, 6.08, y(135.31)),
        span("i", "CMMI8", 7.97, 172.41, 2.88, y(130.98)),
        span("K", "CMMI8", 7.97, 171.76, 7.14, y(138.98)),
        span("+", "CMR6", 5.98, 179.46, 5.59, y(136.71)),
        span("≤", "CMSY10", 11.96, 189.37, 9.30, y(135.31)),
        span("0. Therefore, if we let", "CMR12", 11.96, 201.99, 108.38, y(135.31)),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("a formula");
    let joined = texts(&rewritten).join("|");
    assert!(joined.contains("$c_{i}-c_{K^{+}}\\gamma_{K^{+}}^{i}\\leq"), "{joined}");
}

/// A base-row glyph smaller than the axis row (`y`, set in the script size on the baseline) lies
/// between the lowered `i` and the raised sign after it, so the sign is no script of `i`: it
/// stays a base-row item (`x_{i}y+`), as does `y`.
#[test]
fn should_not_hang_a_sign_on_a_script_across_a_smaller_base_row_glyph() {
    let spans = vec![
        span("x", MMI, 11.96, 100.0, 6.0, 700.0),
        span("i", "CMMI8", 7.97, 106.5, 3.0, 698.0),
        span("y", "CMMI8", 7.97, 110.0, 4.0, 700.0),
        span("+", "CMR6", 5.98, 113.5, 5.6, 700.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("a formula");
    assert_eq!(texts(&rewritten), ["$$x_{i}y+$$"]);
}

/// Gutenberg 33283 p161: `y = \sqrt[3]{\log_{\epsilon}x}`, the radicand a word and the glyph
/// after it, ended by the full stop of the sentence.
#[test]
fn should_write_a_degree_of_a_radical_over_a_multi_glyph_radicand() {
    let spans = vec![
        span("y", MMI, 11.96, 78.27, 5.71, 429.39),
        span("=", MR, 11.96, 87.73, 9.11, 429.39),
        span("p", "QTXDXT+CMEX10", 11.96, 100.80, 11.96, 439.37),
        span("3", "PXXQUV+CMR7", 6.97, 103.47, 3.97, 436.0),
        span("log", MR, 11.96, 112.76, 14.96, 429.39),
        span("x", MMI, 11.96, 133.79, 6.65, 429.39),
        span(".", MR, 11.96, 143.77, 3.25, 429.39),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the equation is rewritten");
    assert_eq!(texts(&rewritten), ["$$y=\\sqrt[3]{\\log x}.$$"]);
}

/// A sign without a degree keeps one item as its radicand: `\sqrt{\log x}` and a sign over the
/// word alone look alike, so the group keeps its source text.
#[test]
fn should_not_close_a_radicand_over_a_word_without_a_degree() {
    let spans = vec![
        span("y", MMI, 11.96, 78.27, 5.71, 429.39),
        span("=", MR, 11.96, 87.73, 9.11, 429.39),
        span("p", "QTXDXT+CMEX10", 11.96, 100.80, 11.96, 439.37),
        span("log", MR, 11.96, 112.76, 14.96, 429.39),
        span("x", MMI, 11.96, 133.79, 6.65, 429.39),
        span(".", MR, 11.96, 143.77, 3.25, 429.39),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the sign is renamed");
    assert!(
        texts(&rewritten).iter().all(|text| !text.contains("\\sqrt")),
        "{:?}",
        texts(&rewritten)
    );
}

/// Gutenberg 33283 p161: `(\log_{\epsilon}x)^{1/3}`, the fraction of the exponent drawn as a
/// `1` over a `3` where a superscript's base would be.
#[test]
fn should_write_a_fraction_set_at_a_superscript_height() {
    let spans = vec![
        span("x", MMI, 11.96, 105.00, 6.65, 429.39),
        span("1", "PXXQUV+CMR7", 6.97, 112.00, 3.97, 437.06),
        span("3", "PXXQUV+CMR7", 6.97, 112.00, 3.97, 430.68),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the formula is rewritten");
    assert_eq!(texts(&rewritten), ["$$x^{\\frac{1}{3}}$$"]);
}

/// Two statements set as one row with a word between them: each is its own formula, and the
/// word stays prose (`(11) y = \sqrt[3]{...} = (...). Let z = ...`).
#[test]
fn should_split_a_row_at_a_word_between_its_formulas() {
    let spans = vec![
        span("a", MMI, 10.0, 100.0, 5.0, 700.0),
        span("=", MR, 10.0, 106.0, 7.8, 700.0),
        span("b", MMI, 10.0, 114.0, 5.0, 700.0),
        span("2", "CMR7", 7.0, 119.0, 4.0, 704.0),
        span("and", MR, 10.0, 126.0, 20.0, 700.0),
        span("c", MMI, 10.0, 149.0, 5.0, 700.0),
        span("=", MR, 10.0, 155.0, 7.8, 700.0),
        span("d", MMI, 10.0, 163.0, 5.0, 700.0),
        span("2", "CMR7", 7.0, 168.0, 4.0, 704.0),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("both statements are rewritten");
    assert_eq!(texts(&rewritten), ["$a=b^{2}$", "and", "$c=d^{2}$"]);
}

/// Gutenberg 33283 p139: `x^2` over `(x^3-8)(x-2)`, the parts set 1.36 em apart by the height of
/// the denominator's brackets, with the exercise number level with the fraction bar.
#[test]
fn should_bind_a_numerator_to_its_fraction_across_the_label_line() {
    let Some((_, rewritten)) = fixture_page("pdf/regression_pages/gutenberg-33283-p139.pdf", 0) else {
        return;
    };
    let rewritten = rewritten.expect("the page sets math");
    assert!(
        texts(&rewritten).contains(&"$$(18)\\frac{x^{2}}{(x^{3}-8)(x-2)}.$$"),
        "{:?}",
        texts(&rewritten)
    );
}

/// Gutenberg 33283 p161: the `(11)` line's radical stays whole with its degree and radicand.
#[test]
fn should_rebuild_the_radical_and_both_statements_of_gutenberg_161() {
    let Some((_, rewritten)) = fixture_page("pdf/regression_pages/gutenberg-33283-p161.pdf", 0) else {
        return;
    };
    let rewritten = rewritten.expect("the page sets math");
    let formulas = texts(&rewritten);
    assert!(
        formulas.contains(&"$(11)y=\\sqrt[3]{\\log_{\\epsilon}x}=(\\log_{\\epsilon}x)^{\\frac{1}{3}}$"),
        "{formulas:?}"
    );
    assert!(
        formulas.contains(&"$z=\\log_{\\epsilon}x;y=z^{\\frac{1}{3}}.$"),
        "{formulas:?}"
    );
}

/// A row split at a word keeps every script `split_rows` attached to it: the inner `3` of
/// `a=b^{2^{3}}` enters through the limit reach, farther from the axis than a stack, and a split
/// that dropped it would publish `a=b^{2}`, which states another formula.
#[test]
fn should_keep_every_attached_script_when_a_row_splits_at_a_word() {
    let spans = vec![
        span("a", MMI, 10.0, 100.0, 5.0, 700.0),
        span("=", MR, 10.0, 106.0, 7.8, 700.0),
        span("b", MMI, 10.0, 114.0, 5.0, 700.0),
        span("2", "CMR7", 7.0, 119.0, 4.0, 707.0),
        span("3", "CMR5", 5.0, 119.0, 3.0, 713.0),
        span("and", MR, 10.0, 128.0, 20.0, 700.0),
        span("c", MMI, 10.0, 151.0, 5.0, 700.0),
        span("=", MR, 10.0, 157.0, 7.8, 700.0),
        span("d", MMI, 10.0, 165.0, 5.0, 700.0),
        span("2", "CMR7", 7.0, 170.0, 4.0, 707.0),
    ];
    let pieces: Vec<super::Piece<'_>> = spans
        .iter()
        .enumerate()
        .filter_map(|(index, span)| super::Piece::new(index, span, span.bbox.y))
        .collect();
    let prose: Vec<&super::Piece<'_>> = pieces
        .iter()
        .filter(|piece| piece.class == super::Class::Prose)
        .collect();
    let groups = super::split_at_prose(pieces.iter().collect(), &prose);
    assert_eq!(groups.len(), 2, "the row splits at the word");
    assert!(
        groups[0].iter().any(|piece| piece.span == 4),
        "the inner exponent stays with its base: {:?}",
        groups[0].iter().map(|piece| piece.span).collect::<Vec<_>>()
    );
}

/// A degree'd radical's argument keeps a decimal point set between digit spans:
/// `\sqrt[3]{1.25}`, not `\sqrt[3]{1}.25`.
#[test]
fn should_keep_a_decimal_point_inside_a_degree_radical() {
    let spans = vec![
        span("y", MMI, 11.96, 78.27, 5.71, 429.39),
        span("=", MR, 11.96, 87.73, 9.11, 429.39),
        span("p", "QTXDXT+CMEX10", 11.96, 100.80, 11.96, 439.37),
        span("3", "PXXQUV+CMR7", 6.97, 103.47, 3.97, 436.0),
        span("1", MR, 11.96, 112.76, 5.85, 429.39),
        span(".", MR, 11.96, 118.61, 3.25, 429.39),
        span("25", MR, 11.96, 121.86, 9.0, 429.39),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the equation is rewritten");
    assert_eq!(texts(&rewritten), ["$$y=\\sqrt[3]{1.25}$$"]);
}

/// A point after the radicand ends the sentence, not the number: it stays outside the radical.
#[test]
fn should_keep_a_sentence_point_outside_a_degree_radical() {
    let spans = vec![
        span("y", MMI, 11.96, 78.27, 5.71, 429.39),
        span("=", MR, 11.96, 87.73, 9.11, 429.39),
        span("p", "QTXDXT+CMEX10", 11.96, 100.80, 11.96, 439.37),
        span("3", "PXXQUV+CMR7", 6.97, 103.47, 3.97, 436.0),
        span("x", MMI, 11.96, 112.76, 6.65, 429.39),
        span(".", MR, 11.96, 120.0, 3.25, 429.39),
    ];
    let rewritten = rewrite_math_spans(&spans).expect("the equation is rewritten");
    assert_eq!(texts(&rewritten), ["$$y=\\sqrt[3]{x}.$$"]);
}
