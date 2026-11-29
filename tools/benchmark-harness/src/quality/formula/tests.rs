use super::*;

fn formulas(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|text| text.to_string()).collect()
}

#[test]
fn identical_formulas_score_zero() {
    let gt = formulas(&["E = mc^{2}", "a + b"]);
    let score = score_formulas(&formulas(&["$$a+b$$", "$$E=mc^2$$"]), &gt).unwrap();
    assert_eq!(score.edit_distance, 0.0);
    assert_eq!(score.formula_count, 2);
}

#[test]
fn a_missing_formula_counts_its_whole_length() {
    // "a+b" matched exactly (0 of 3), "c" unmatched (1 of 1): 1 / 4.
    let score = score_formulas(&formulas(&["a+b"]), &formulas(&["a+b", "c"])).unwrap();
    assert!((score.edit_distance - 0.25).abs() < 1e-12);
    assert_eq!(score_formulas(&[], &formulas(&["x"])).unwrap().edit_distance, 1.0);
}

#[test]
fn extra_predicted_formulas_are_ignored() {
    let score = score_formulas(&formulas(&["x", "y", "z"]), &formulas(&["x"])).unwrap();
    assert_eq!(score.edit_distance, 0.0);
}

#[test]
fn no_ground_truth_formula_has_no_score() {
    assert_eq!(score_formulas(&formulas(&["x"]), &[]), None);
    assert_eq!(score_formulas(&formulas(&["x"]), &formulas(&[""])), None);
}

#[test]
fn finds_every_math_span_outside_html_tables() {
    let output = "Text $$a+b$$ and $c$ and \\[d\\]\n<table><tr><td>$t$</td></tr></table>";
    assert_eq!(
        formulas_in_output(output),
        vec!["$$a+b$$".to_string(), "$c$".to_string(), "\\[d\\]".to_string()]
    );
}

#[test]
fn parses_the_formulas_sidecar() {
    assert_eq!(
        parse_formulas_sidecar(r#"{"formulas": ["x^2", "y"]}"#).unwrap(),
        formulas(&["x^2", "y"])
    );
}
