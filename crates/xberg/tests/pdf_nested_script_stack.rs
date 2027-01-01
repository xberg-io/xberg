#![cfg(feature = "pdf")]

mod helpers;

use xberg::core::config::{ExtractionConfig, OutputFormat, PageConfig};

fn skip_regression_pages() -> bool {
    let skip = std::env::var_os("XBERG_REGRESSION_PAGES_SKIP").is_some_and(|value| value == "1");
    if skip {
        assert!(
            std::env::var_os("CI").is_none(),
            "XBERG_REGRESSION_PAGES_SKIP=1 must not be set in CI"
        );
    }
    skip
}

fn page_markdown(name: &str) -> Option<String> {
    if skip_regression_pages() {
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
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let document = helpers::extract_uri_document_blocking(&path, Some("application/pdf"), &config)
        .expect("regression page extracts");
    Some(document.content)
}

fn page_lines(name: &str) -> Option<Vec<String>> {
    let content = page_markdown(name)?;
    let stripped = content
        .replace("<sup>", "")
        .replace("</sup>", "")
        .replace("<sub>", "")
        .replace("</sub>", "")
        .replace(['*', '~', '\\'], "");
    Some(
        stripped
            .lines()
            .map(|line| line.split_whitespace().collect::<String>())
            .collect(),
    )
}

fn assert_one_line(name: &str, expected: &str) {
    let Some(lines) = page_lines(name) else {
        return;
    };
    let needle: String = expected.split_whitespace().collect();
    assert!(
        lines.iter().any(|line| line.contains(&needle)),
        "{expected:?} is not on one line of {name}:\n{}",
        lines.join("\n")
    );
}

#[test]
fn should_keep_a_subscripted_exponent_with_its_base_in_arxiv_00970_equation_7() {
    assert_one_line("arxiv-2403.00970v1-p3", "(τ)e c1 τ dτ");
}

#[test]
fn should_keep_a_two_member_exponent_with_its_base_in_arxiv_01153_equation_4() {
    // The native math pass writes equation 4 as TeX, its exponent `j\theta_{R}` whole on its base.
    assert_markup(
        "arxiv-2403.01153v1-p3",
        "\\parallel H_{R}(f,t)\\parallel\\cdot e^{j\\theta_{R}}=\\alpha(",
    );
}

#[test]
fn should_keep_a_series_term_exponent_with_its_base_in_gutenberg_38769_exercise_3() {
    // The native math pass writes exercise 4's series as TeX, each exponent `s_i` and `t_i`
    // whole on its `n`.
    assert_markup(
        "gutenberg-38769-p412",
        concat!(
            "(a_{1}n^{s_{1}}+a_{2}n^{s_{2}}+\\cdot\\cdot\\cdot+a_{k}n^{s_{k}})",
            "/(b_{1}n^{t_{1}}+b_{2}n^{t_{2}}+\\cdot\\cdot\\cdot+b_{l}n^{t_{l}}),",
        ),
    );
}

#[test]
fn should_keep_a_subscripted_exponent_with_its_base_in_plos_1010783_state_space() {
    assert_one_line("plos-journal.pcbi.1010783-p4", "2 Rþnx is the vector");
}

fn assert_markup(name: &str, fragment: &str) {
    let Some(markdown) = page_markdown(name) else {
        return;
    };
    assert!(
        markdown.contains(fragment),
        "{fragment:?} is not in the Markdown of {name}:\n{markdown}"
    );
}

fn assert_no_markup(name: &str, fragment: &str) {
    let Some(markdown) = page_markdown(name) else {
        return;
    };
    assert!(
        !markdown.contains(fragment),
        "{fragment:?} is in the Markdown of {name}:\n{markdown}"
    );
}

#[test]
fn should_keep_the_subscript_of_h_and_the_indexed_exponent_in_separate_runs_in_arxiv_02305_equation_3() {
    // The native math pass writes equations 3 and 4 as TeX: the index `⟨xy⟩,f` of H and its
    // exponent each whole, with the text-font `des` of equation 4 inside the exponent.
    assert_markup(
        "arxiv-2305.08917v2-p2",
        "H_{\\langle xy\\rangle,f}^{\\mathbb{Z}_{2}}=tc_{x,f}^{\\dagger}s_{xy,f}^{1}c_{y,f}",
    );
    assert_markup(
        "arxiv-2305.08917v2-p2",
        "H_{\\langle xy\\rangle,f}^{\\mathbb{Z}_{2},\\mathrm{des}}=-2tn_{x,f}",
    );
    assert_markup(
        "arxiv-2305.08917v2-p2",
        "H_{\\langle xy\\rangle,f}^{U(1),\\mathrm{des}}=-tn_{x,f}",
    );
    assert_no_markup("arxiv-2305.08917v2-p2", "des$H");
    assert_no_markup("arxiv-2305.08917v2-p2", "^{(g),}");
}

#[test]
fn should_mark_the_scripts_of_s_and_sigma_in_arxiv_02305() {
    // The page sets the relation in TeX math fonts, so it is rebuilt as inline math.
    assert_markup("arxiv-2305.08917v2-p2", "$s^{1}=\\sigma^{1}/2$ couples to fermions");
}

#[test]
fn should_not_take_the_closing_bracket_piece_for_a_superscript_in_openstax_business_statistics() {
    assert_no_markup("openstax-introductory-business-statistics-1e-p362", "<sup>⎞");
}

#[test]
fn should_hold_the_exponent_n_in_the_superscript_of_r_in_plos_1010783() {
    assert_markup("plos-journal.pcbi.1010783-p4", "2 R<sub>þ</sub> <sup>n</sup>");
    assert_no_markup("plos-journal.pcbi.1010783-p4", "\nn<sub>x</sub> n<sub>y</sub>\n");
}

#[test]
fn should_keep_the_stack_scripts_of_arxiv_01153_equations_2_and_3_on_their_base() {
    // The native math pass writes equations 2 and 3 as TeX, each exponent on its base; `\theta s`
    // flattens the index of θ as the `<sup>jθs</sup>` reading did.
    assert_markup(
        "arxiv-2403.01153v1-p3",
        "H(f,t)=\\parallel H(f,t)\\parallel\\cdot e^{i\\theta}\n$$\n\n(2)",
    );
    assert_markup(
        "arxiv-2403.01153v1-p3",
        concat!(
            "\\parallel H(f,t)\\parallel\\cdot e^{j\\theta}=\\parallel H_{s}(f,t)\\parallel\\cdot e^{j\\theta s}",
            "+\\parallel H_{m}(f,t)\\parallel\\cdot e^{j\\theta m}",
        ),
    );
    assert_markup(
        "arxiv-2403.01153v1-p3",
        "$$+\\parallel H_{n}(f,t)\\parallel\\cdot e^{j\\theta n}$$",
    );
    assert_no_markup("arxiv-2403.01153v1-p3", "\njθs\n\n∥H");
}

#[test]
fn should_keep_the_subscript_of_psi_in_nist_sp800_22_p49() {
    assert_markup(
        "nist-sp800-22r1a-p49",
        "- (3) Compute: ψ<sup>*2*</sup><sub>*m*</sub> = ∑",
    );
}

/// The sources set a fraction in each exponent or index: the glyph stream of gutenberg-33283-p84 reads
/// `x`, `−`, `1`, `2` for x^{−1/2}, p161 `z`, `−`, `2`, `3` for z^{−2/3}, and arxiv-2405.00569 p4 `f`,
/// `j`, `+`, `3`, `2` for f_{j+3/2}. A numerator over a denominator is no script stack, so none of
/// them may read as an integer power or index.
#[test]
fn should_not_flatten_the_fractional_powers_of_gutenberg_33283_p84_and_p161_into_integers() {
    assert_no_markup("gutenberg-33283-p84", "x<sup>−");
    assert_no_markup("gutenberg-33283-p84", "<sup>− 2</sup>");
    // The native math pass writes this formula as TeX with the fractional power whole.
    assert_markup("gutenberg-33283-p84", "\\theta=3a^{2}x^{-\\frac{1}{2}};");
    assert_no_markup("gutenberg-33283-p161", "z<sup>−");
    assert_no_markup("gutenberg-33283-p161", "<sup>− 3</sup>");
}

#[test]
fn should_not_move_a_denominator_into_the_half_cell_index_of_arxiv_00569_p4() {
    assert_no_markup("arxiv-2405.00569v2-p4", "f<sub>j+2</sub> 3");
    assert_no_markup("arxiv-2405.00569v2-p4", "f<sub>j+2</sub> 1");
    assert_one_line("arxiv-2405.00569v2-p4", "(2.5)f");
}

#[test]
fn should_not_flatten_the_half_power_of_the_root_in_gutenberg_38769_p500() {
    assert_no_markup("gutenberg-38769-p500", "2π</sup>");
}

/// Glyph boxes of plos-journal.pcbi.1010783 p4 (pdftotext -bbox, pt) for the first dimension: `R`
/// x 284.49 to 291.71 y 522.59 to 532.59; `n` x 291.69 to 294.88 y 521.69 to 527.69 (raised); `þ`
/// x 291.69 to 296.30 y 529.05 to 534.45 (lowered), the plus sign of `R`; `x` x 294.92 to 297.28,
/// which starts where `n` ends and is its index. The subscript of `R` is one run and `n` with its
/// index `x` follows it, so the dimension reads `Rþnx`. Every dimension keeps it.
#[test]
fn should_read_the_plus_of_r_as_its_own_run_before_the_exponent_and_its_index_in_plos_1010783() {
    for dimension in [
        "Rþnx is the vector of state",
        "Rþny is the parameter vector",
        "Rþnu is the vector of constant",
    ] {
        assert_one_line("plos-journal.pcbi.1010783-p4", dimension);
    }
    assert_markup(
        "plos-journal.pcbi.1010783-p4",
        "R<sub>þ</sub> <sup>n</sup><sub>x</sub> is the vector of state variables",
    );
    assert_no_markup("plos-journal.pcbi.1010783-p4", "<sub>x þ</sub>");
}

#[test]
fn should_restore_the_script_markup_on_algebra_page_1555() {
    if skip_regression_pages() {
        return;
    }
    let path = helpers::get_test_file_path(concat!(
        "pdf/algebra_topology_differential_calculus_and_optimization_theory_",
        "for_computer_science_and_machine_learning_2019_math_deep.pdf"
    ));
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        pages: Some(PageConfig {
            extract_pages: true,
            insert_page_markers: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let document = helpers::extract_uri_document_blocking(&path, Some("application/pdf"), &config)
        .expect("public algebra fixture extracts");
    let page = |number| {
        let marker = format!("<!-- PAGE {number} -->");
        let next_marker = format!("<!-- PAGE {} -->", number + 1);
        document
            .content
            .split_once(&marker)
            .and_then(|(_, rest)| rest.split_once(&next_marker))
            .expect("algebra page has both Markdown markers")
            .0
    };
    let markdown = page(1555);
    let expression = "γ<sup>j+</sup> <sub>k</sub><sup>−</sup>";
    assert!(markdown.contains(expression), "page 1555 is missing {expression:?}");
    assert!(!markdown.contains("<sup>− j"), "page 1555 fused distinct script runs");
    // The raised signs of the two lowered indices are scripts of those indices, so the display
    // equation and the inline inequality each stay one formula.
    for formula in [
        "$$\n\\theta^{+}=u_{k^{-}}/\\gamma_{k^{-}}^{j^{+}}\\geq0,\n$$",
        "$c_{i}-c_{K^{+}}\\gamma_{K^{+}}^{i}\\leq$ 0.",
        "$y^{+}=c_{K^{+}}A_{K^{+}}^{-1}$",
    ] {
        assert!(
            markdown.contains(formula),
            "page 1555 is missing {formula:?}:\n{markdown}"
        );
    }
    // The three cases of `u_i^+` stay one spliced formula: its rows are bridged by script-size
    // pieces 1.4 em apart, and spelling the block needs a `cases` environment this pass does not
    // build (#3574 keeps that out of scope).
    let neighbor = page(1524);
    assert!(
        neighbor.contains("$A_{K^{+}}=$ $A_{K}E(\\gamma_{K}^{j^{+}})$"),
        "page 1524 lost the plus of the lowered index or the product:\n{neighbor}"
    );
    assert!(
        neighbor.contains("k_{\\ell-1},j^{+},k_{\\ell+1}"),
        "the CMMI ℓ is not \\ell:\n{neighbor}"
    );
    assert!(
        page(1522).trim_start().starts_with(concat!(
            "1522 CHAPTER 46. THE SIMPLEX ALGORITHM\n\nSince $\\gamma_{\\ell}=\\gamma_{k^{-}}^{j^{+}}>$ 0, ",
            "the matrix E(γ) is invertible, and it is easy to check that its inverse is given by",
        )),
        "page 1522 does not open on its head and the whole sentence of the ℓ-indexed γ"
    );
    assert!(
        page(1522).contains(concat!(
            "\n\nConsequently, if $A_{K}$ and $A_{K}^{-1}$ are available, then $A_{K^{+}}$ and $A_{K^{+}}^{-1}$ ",
            "can be computed cheaply in terms of $A_{K}$ and $A_{K}^{-1}$ and matrices of the form E(γ). ",
            "Then the systems ($&#42;&#95;{\\gamma}$) to find the vectors $\\gamma_{K}^{j}$ can be solved cheaply.\n\n",
        )),
        "page 1522 parts the second passage around its formulas"
    );
    assert!(page(1514).contains(
        "A<sup>j</sup> = γ<sup>j+</sup> <sub>k</sub><sup>−</sup>A<sup>k</sup> + γ<sub>k</sub> A<sup>k</sup>,"
    ));
    assert!(page(1521).contains("to determine which index j<sup>+</sup> ∈/ K should enter the new basis"));
    assert!(page(1523).contains("The entry γ<sup>j+</sup> <sub>k</sub><sup>−</sup> is called the pivot element."));
}
