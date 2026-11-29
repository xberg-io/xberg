use super::*;

#[test]
fn inline_latex_loses_macro_names_but_keeps_its_letters() {
    assert_eq!(
        normalized_text("Maximal oxygen consumption $ \\mathrm{V O_{2} m a x} $ in ml"),
        "MaximaloxygenconsumptionVO_2maxinml"
    );
    assert_eq!(
        normalized_text("contents ( $ \\mu g $ $ g^{-1} $ ）in"),
        "contentsμgg1in"
    );
    assert_eq!(normalized_text("$ ^{1} $ Return"), "1Return");
    assert_eq!(normalized_text("$ \\copyright $ 2014 WILEY-VCH"), "2014WILEYVCH");
}

#[test]
fn formulas_without_latex_signals_keep_their_text() {
    assert_eq!(normalized_text("$ 50\\% $ off"), "50off");
    assert_eq!(normalized_text("Page 12 of 30"), "Page12of30");
}

#[test]
fn circled_characters_become_their_inner_character() {
    assert_eq!(replace_textcircle("① first ⑳ Ⓐ ⓩ"), "1 first 20 A z");
    assert_eq!(
        normalized_text("front matter $ \\textcircled{c} $ 2003"),
        "frontmatterc2003"
    );
}

#[test]
fn clean_string_drops_escaped_tab_and_slash_n_pairs() {
    assert_eq!(clean_string("km/n a\\tb\tc"), "kmabc");
}

#[test]
fn complex_inline_formulas_are_left_alone() {
    assert!(should_skip_inline_formula("a & b"));
    assert!(should_skip_inline_formula("\\begin{array} x"));
    assert!(should_skip_inline_formula("{a"));
    assert!(!should_skip_inline_formula("\\mu g"));
}

#[test]
fn guards_fall_back_to_the_raw_latex() {
    assert!(likely_bad_latex("\\left( x"));
    assert!(likely_bad_latex("{x"));
    assert!(looks_like_weak_latex_input("\\"));
    assert!(!looks_like_weak_latex_input("\\mathrm{V O_{2}}"));
}

#[test]
fn normalizes_formulas_as_upstream() {
    assert_eq!(normalized_formula("\\mathrm{E} = mc^{2}"), "e=mc^2");
    assert_eq!(normalized_formula("$$ x \\quad \\text{if} \\; y $$"), "xify");
    assert_eq!(normalized_formula("\\begin{array}{cc} a & b \\end{array}"), "ab");
    assert_eq!(normalized_formula("\\tag{3} x + 1"), "x+1");
    assert_eq!(normalized_formula("\\[ y \\]"), "y");
    assert_eq!(normalized_formula("text \\( a_{1} \\) more"), "a_1");
}

#[test]
fn strips_balanced_commands_and_tags() {
    assert_eq!(strip_command_with_group("a\\phantom{b{c}}d", "\\phantom"), "ad");
    assert_eq!(strip_formula_tags("x \\tag*{2} \\notag"), "x  ");
    assert_eq!(strip_formula_delimiters("$$ $x$ $$"), "x");
}

#[test]
fn accent_macros_compose_onto_each_argument_character() {
    assert_eq!(latex_to_text("\\hat{xy}"), "x\u{302}ŷ");
    assert_eq!(latex_to_text("\\hat \\alpha"), "α\u{302}");
    assert_eq!(latex_to_text("\\hat{} x"), " x");
    assert_eq!(normalized_text("$ \\frac{1}{2} \\sqrt{x} \\hat{y} \\ell $"), "12xŷℓ");
    assert_eq!(
        normalized_text(
            "$\\hat{y}\\bar{a}\\tilde{n}\\dot{x}\\ddot{u}\\vec{v}\\acute{e}\\grave{a}\\breve{g}\\check{c}$"
        ),
        "ŷañẋüvéàğč"
    );
    assert_eq!(normalized_text("$\\hat{\\alpha}\\hat{xy}\\hat y\\hat{q}$"), "αxŷŷq");
    assert_eq!(
        normalized_text("$\\'e \\\"o \\c{c} \\v{s} \\hat{\\i} \\~n \\u{g}$"),
        "éöçšîñğ"
    );
    assert_eq!(normalized_text("$\\vec{F}=m\\vec{a}$"), "Fma");
}
