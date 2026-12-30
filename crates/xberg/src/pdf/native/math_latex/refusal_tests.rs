//! The refusal rules of #3487, against the real pages they were written for: wrong rebuilt math
//! falls back to its source spans, and the formulas main publishes keep their TeX.
//!
//! One test per rule, one per page the rule was meant to fix, and one per page it once broke.

use super::reliability::{publishable_tex, tex_is_reliable, without_punctuation_scripts};
use super::rewrite_page_math;
use xberg_native_pdf::document::ReadingOrder;
use xberg_native_pdf::layout::TextSpan;

/// The page's spans as the plain path reads them, and its math rewrite; `None` when the fixture
/// has not been fetched, which skips the test unless `XBERG_REQUIRE_TEST_FIXTURES=1`.
fn fixture_page(relative: &str) -> Option<(Vec<TextSpan>, Option<Vec<TextSpan>>)> {
    let Some(bytes) = crate::utils::read_test_fixture(relative) else {
        assert!(
            std::env::var_os("XBERG_REQUIRE_TEST_FIXTURES").is_none_or(|value| value != "1"),
            "XBERG_REQUIRE_TEST_FIXTURES=1 but {relative} is missing"
        );
        return None;
    };
    let document = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("fixture PDF must parse");
    let spans = document
        .extract_spans_with_reading_order(0, ReadingOrder::ColumnAware)
        .expect("fixture page must extract");
    let rewritten = rewrite_page_math(&document, 0, &spans);
    Some((spans, rewritten))
}

/// The rewritten spans holding math, without their delimiters; `None` when the fixture is not
/// available. A page that is available with no formulas is `Some(vec![])`, so the rejection
/// tests still observe that case.
fn formulas(relative: &str) -> Option<Vec<String>> {
    let (_, rewritten) = fixture_page(relative)?;
    Some(
        rewritten
            .unwrap_or_default()
            .iter()
            .map(|span| span.text.as_str())
            .filter(|text| text.starts_with('$'))
            .map(|text| text.trim_matches('$').to_owned())
            .collect(),
    )
}

fn page_sets_math(relative: &str) -> bool {
    fixture_page(relative).is_some_and(|(_, rewritten)| rewritten.is_some())
}

#[test]
fn should_refuse_a_script_that_is_only_a_label_or_an_operator_on_no_base() {
    for broken in [
        "{}_{9.}x^{2}y_{2}^{2}+3xy_{\\times}2c+1_{.}",
        "{}^{12.}16a^{2}-9b^{2}{}^{\\div}4a-3b^{.}",
        "4440.3\\pm1.3_{+4^{-}}^{+4.1}{}_{4}{}_{.}{}_{.}{}_{1}",
        "{}_{(16)}5x^{2}+8x-12",
    ] {
        assert!(publishable_tex(broken).is_none(), "{broken}");
    }
}

/// The chain of `4440.3...` as the layout pass writes it, before the punctuation scripts are
/// written back: `{}_{4}{}_{.}{}_{.}{}_{1}` is a chain of column pieces, but rewritten it reads
/// `{}_{4}..{}_{1}`, where no other rule finds a link. An isolated trailing full stop stays a
/// punctuation script and is still written as punctuation.
#[test]
fn should_refuse_a_fragment_chain_before_writing_its_punctuation() {
    let chain = "4440.3\\pm1.3_{+4^{-}}^{+4.1}{}_{4}{}_{.}{}_{.}{}_{1}";
    assert!(publishable_tex(chain).is_none(), "{chain}");
    assert_eq!(
        publishable_tex("2a[8\\sin(\\omega)]_{.}").as_deref(),
        Some("2a[8\\sin(\\omega)].")
    );
}

/// The same labels, operators and signs on a base are exponents and indexes.
#[test]
fn should_keep_a_label_or_an_operator_script_that_hangs_on_a_base() {
    for kept in ["K^{\\times}", "W^{\\pm}", "f^{(3)}", "x^{\\div 2}", "P_{j,j+1}^{+}"] {
        assert!(tex_is_reliable(kept), "{kept}");
    }
}

/// Real prescripts and base-less indexes from pages main publishes: a row of matrix entries
/// (`{}^{-32.1699}{}^{-0.0358}{}^{-131.646}`), a label line that is a left index
/// (`{}^{X^{\infty}}{}_{(n-1)!}`) and a sum index on no base (`{}_{j=1}e`).
#[test]
fn should_keep_a_chain_of_base_less_scripts_that_name_something() {
    for kept in [
        "A:={}^{-32.1699}{}^{-0.0358}{}^{-131.646}\\frac{-3.1099}{0.9281}",
        "{}^{X^{\\infty}}P_{r}(n)\\frac{x^{n}}{n!}=A_{1}{}^{X^{\\infty}}{}_{(n-1)!}",
        "(x+h)^{m}=x^{m}+\\cdot\\cdot\\cdot+{}_{n-1}x^{m-n+1}h^{n-1}",
        "L=-\\log_{P_{N}}\\frac{e^{sp}}{{}_{j=1}e}_{sj}",
        "{}^{Z}{}_{0}{}^{\\infty}f\\frac{1}{2}ax+\\frac{b}{x}",
    ] {
        assert!(tex_is_reliable(kept), "{kept}");
    }
}

#[test]
fn should_write_a_trailing_full_stop_as_punctuation_not_as_a_script() {
    assert_eq!(
        without_punctuation_scripts("2a[8\\sin(\\omega)]_{.}"),
        "2a[8\\sin(\\omega)]."
    );
    assert_eq!(without_punctuation_scripts("x{}_{,}y"), "x,y");
    assert_eq!(without_punctuation_scripts("a_{i,j}+b^{2}"), "a_{i,j}+b^{2}");
}

/// `{}_{1}-` and its like: the two script-size cells of a `1/2` table column, no operand of
/// their own. arXiv 2312.13591 p5 and p8 set a dozen of them.
#[test]
fn should_not_publish_a_table_cell_fragment_as_a_formula() {
    for page in [
        "pdf/regression_pages/arxiv-2312.13591v2-p5.pdf",
        "pdf/regression_pages/arxiv-2312.13591v2-p8.pdf",
    ] {
        if !page_sets_math(page) {
            continue;
        }
        let Some(formulas) = formulas(page) else {
            continue;
        };
        for formula in formulas {
            let bare: String = formula.chars().filter(|c| !c.is_whitespace()).collect();
            let fragment = bare.starts_with("{}_")
                && bare
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '{' | '}' | '_' | '^' | '-' | '+'));
            assert!(!fragment, "{page} publishes the cell fragment {formula:?}");
        }
    }
}

/// Gutenberg 36670 p140 and p251: a printed exercise number (`9.`) never hangs on the formula
/// beside it as a subscript.
#[test]
fn should_not_hang_an_exercise_number_on_a_formula() {
    for page in [
        "pdf/regression_pages/gutenberg-36670-p140.pdf",
        "pdf/regression_pages/gutenberg-36670-p251.pdf",
    ] {
        if !page_sets_math(page) {
            continue;
        }
        let Some(formulas) = formulas(page) else {
            continue;
        };
        for formula in formulas {
            assert!(!formula.contains("{}_{9."), "{page} hangs the label: {formula:?}");
            assert!(!formula.contains("{}^{(1"), "{page} hangs the label: {formula:?}");
        }
    }
}

/// Gutenberg 36670 p189: `-2/4 = -13/26`, the exercise the label rules once scattered because
/// a `1` of the line above sat 1.33 em over the numerator.
#[test]
fn should_keep_the_fraction_of_the_exercise_above_it() {
    let Some(formulas) = formulas("pdf/regression_pages/gutenberg-36670-p189.pdf") else {
        return;
    };
    assert!(
        formulas
            .iter()
            .any(|formula| formula == "-\\frac{2}{4}=-\\frac{13}{26}."),
        "the fraction is not published"
    );
}

/// Gutenberg 38769 p74: `(1+x)^3/(1-x)^2`, beside a full-size prescript (`{}^{1+y}{}^{6}`).
#[test]
fn should_keep_a_fraction_under_a_row_of_prescripts() {
    let Some(formulas) = formulas("pdf/regression_pages/gutenberg-38769-p74.pdf") else {
        return;
    };
    assert!(
        formulas
            .iter()
            .any(|formula| formula.contains("\\frac{(1+x)^{3}}{(1-x)^{2}}")),
        "the fraction is not published"
    );
}

/// Gutenberg 38769 p338 and p490: the `m` numerator of the p338 expansion binds to its `n-1`
/// denominator, and p490's `(n-1)!` binds to the `xn` numerator it sits under, rather than
/// standing as a base-less left index and subscript. The p490 sum and its upper bound
/// stay with the expression they precede.
#[test]
fn should_keep_a_left_index_and_the_index_on_its_other_side() {
    let Some(left) = formulas("pdf/regression_pages/gutenberg-38769-p338.pdf") else {
        return;
    };
    assert!(
        left.iter().any(|formula| formula.contains("\\frac{m}{n-1}x")),
        "the m over n-1 fraction is not published: {left:?}"
    );
    let Some(formulas) = formulas("pdf/regression_pages/gutenberg-38769-p490.pdf") else {
        return;
    };
    assert!(
        formulas
            .iter()
            .any(|formula| formula.contains("\\sum") && formula.contains("^{\\infty}") && formula.contains("P_{r}(n)")),
        "the sum, its upper limit and the polynomial operand must stay together"
    );
    // The raw-span rebuild spells the numerator `xn`: the superscript `n` is a separate span the
    // plain extraction does not join to its base. The published page binds it, so the snapshot
    // guards the exponent the rebuild cannot see.
    assert!(
        formulas.iter().any(|formula| {
            let Some((_, right)) = formula.split_once('=') else {
                return false;
            };
            right.split('+').any(|term| {
                term.strip_prefix("A_{1}")
                    .is_some_and(|operand| operand.contains("\\sum") && operand.contains("\\frac{xn}{(n-1)!}"))
            })
        }),
        "the A1 sum and its factorial denominator are not bound to the numerator: {formulas:?}"
    );
    let snapshot = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/pdf/regression_pages/gutenberg-38769-p490.md"
    ))
    .expect("the p490 snapshot is committed");
    assert!(
        snapshot.contains("\\frac{x^{n}}{(n-1)!}"),
        "the published formula lost the numerator's exponent"
    );
}

/// Gutenberg 38769 p458: the integral sign is published with both limits and its integrand.
#[test]
fn should_keep_the_integral_with_its_limits_and_integrand() {
    let Some(formulas) = formulas("pdf/regression_pages/gutenberg-38769-p458.pdf") else {
        return;
    };
    assert!(
        formulas.iter().any(|formula| {
            formula.contains("\\int")
                && formula.contains("_{0}")
                && formula.contains("^{\\infty}")
                && formula.contains("\\frac{1}{2}ax+\\frac{b}{x}")
        }),
        "the integral, its limits and its integrand must stay together"
    );
}

/// arXiv 2405.00569 p9 and p12: equation (4.1)/(5.1) keeps its TeX, and the full stop printed
/// after it is written as punctuation.
#[test]
fn should_keep_equation_five_one_and_write_its_full_stop_as_punctuation() {
    let Some(formulas) = formulas("pdf/regression_pages/arxiv-2405.00569v2-p9.pdf") else {
        return;
    };
    assert!(
        formulas
            .iter()
            .any(|formula| formula.contains("\\frac{2c}{35}[20\\sin(\\omega)-8\\sin(\\frac{5\\omega}{2})].")),
        "equation (4.1) is not published"
    );
    assert!(
        !formulas
            .iter()
            .any(|formula| formula.contains("\\sin(\\frac{5\\omega}{2})]_{.}")),
        "the full stop is still a subscript"
    );
}

/// arXiv 2403.01153 p4: display sums belong to both terms of the loss function.
#[test]
fn should_keep_display_sums_in_both_terms_of_the_loss() {
    let Some(formulas) = formulas("pdf/regression_pages/arxiv-2403.01153v1-p4.pdf") else {
        return;
    };
    assert!(
        formulas.iter().any(|formula| {
            formula.matches("\\sum").count() == 2
                && formula.contains("i\\in P")
                && formula.contains("j\\in N")
                && formula.contains("\\max(0,\\gamma-s_{i})")
                && formula.contains("\\max(0,s_{j}-\\gamma)")
        }),
        "both sums must keep their index sets and loss terms"
    );
}

/// arXiv 2302.00681 p3: a refused formula's glyphs never interleave into the prose words around
/// it (`trivj i,i ially`).
#[test]
fn should_not_scatter_refused_glyphs_into_the_prose() {
    let Some((_, Some(rewritten))) = fixture_page("pdf/regression_pages/arxiv-2302.00681v1-p3.pdf") else {
        return;
    };
    for span in &rewritten {
        assert!(!span.text.contains("trivj"), "{:?}", span.text);
        assert!(!span.text.contains("i,i ially"), "{:?}", span.text);
    }
}
