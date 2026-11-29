use super::super::{
    TextRepairWitnesses, blocks_to_paragraphs, compute_paragraph_gap_ys, is_edge_script_of, segments_to_paragraphs,
};
use super::*;
use crate::types::document_structure::AnnotationKind;

fn segment(text: &str, x: f32, width: f32, baseline: f32, font_size: f32) -> SegmentData {
    SegmentData {
        text: text.to_string(),
        x,
        y: baseline,
        width,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: baseline,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
    }
}

fn paragraphs_of(segments: Vec<SegmentData>, body_size: f32) -> Vec<PdfParagraph> {
    let gaps = compute_paragraph_gap_ys(&segments);
    segments_to_paragraphs(segments, &[(body_size, None)], &gaps, &TextRepairWitnesses::default())
}

fn texts(paragraph: &PdfParagraph) -> Vec<&str> {
    paragraph
        .lines
        .iter()
        .flat_map(|line| &line.segments)
        .map(|segment| segment.text.as_str())
        .collect()
}

fn line_texts(paragraphs: &[PdfParagraph]) -> Vec<Vec<Vec<String>>> {
    paragraphs
        .iter()
        .map(|paragraph| {
            paragraph
                .lines
                .iter()
                .map(|line| line.segments.iter().map(|segment| segment.text.clone()).collect())
                .collect()
        })
        .collect()
}

/// The paragraph that holds `run` as consecutive segments, if one does.
fn holding<'a>(paragraphs: &'a [PdfParagraph], run: &[&str]) -> Option<&'a PdfParagraph> {
    paragraphs
        .iter()
        .find(|paragraph| texts(paragraph).windows(run.len()).any(|window| window == run))
}

/// NIST SP 800-22 p. 115 at its measured geometry (pdftotext boxes, baselines from the page
/// height), in the order reading order gave it: the exponent `2` above the rule's line, the line,
/// `D.3`, the indices `i+1` and `i`, the section title, then the two footnotes.
fn rule_page() -> Vec<SegmentData> {
    vec![
        segment("numbers) in the sequence via the rule:", 72.0, 167.41, 239.04, 10.92),
        segment("2", 286.09, 5.22, 218.88, 6.96),
        segment("x", 248.55, 4.84, 213.83, 10.92),
        segment("= x", 269.09, 15.03, 213.84, 10.92),
        segment("mod p", 292.34, 27.16, 213.84, 10.92),
        segment(", for i ≥ 0.", 319.53, 43.91, 213.84, 10.92),
        segment("D.3", 72.0, 17.07, 187.44, 10.92),
        segment("i+1", 253.42, 11.89, 212.28, 6.96),
        segment("i", 284.15, 1.93, 212.28, 6.96),
        segment(
            "Quadratic Congruential Generator II (QCG-II)",
            136.8,
            232.22,
            187.44,
            10.92,
        ),
        segment(
            "The input parameter to the QCG-II is fixed in code.",
            72.0,
            374.57,
            162.96,
            10.92,
        ),
        segment("12", 72.0, 6.0, 119.28, 6.0),
        segment("Fishman, G. S. and L. R. Moore (1986).", 78.0, 460.7, 115.32, 9.0),
        segment("13", 72.0, 6.0, 98.64, 6.0),
        segment(
            "Additional information may be found in Chapter 16.",
            78.0,
            453.69,
            94.68,
            9.0,
        ),
    ]
}

/// The text of the element holding `needle`, with the text each annotation of `kind` covers.
fn scripts_of(paragraphs: Vec<PdfParagraph>, needle: &str, kind: &AnnotationKind) -> Vec<String> {
    let document = crate::pdf::structure::assembly::assemble_internal_document(
        vec![paragraphs],
        &[],
        None,
        &[],
        &Default::default(),
    );
    let element = document
        .elements
        .iter()
        .find(|element| element.text.contains(needle))
        .unwrap_or_else(|| panic!("an element holds {needle:?}"));
    element
        .annotations
        .iter()
        .filter(|annotation| &annotation.kind == kind)
        .map(|annotation| element.text[annotation.start as usize..annotation.end as usize].to_string())
        .collect()
}

#[test]
fn the_qcg_rule_reads_as_one_line_with_its_indices_and_exponent_inline() {
    let paragraphs = paragraphs_of(rule_page(), 10.92);
    let rule = ["x", "i+1", "= x", "i", "2", "mod p", ", for i ≥ 0."];
    assert!(
        holding(&paragraphs, &rule).is_some(),
        "the rule is one run: {:?}",
        line_texts(&paragraphs)
    );
    let rule_paragraph = holding(&paragraphs, &rule).expect("the rule paragraph");
    let rule_line = rule_paragraph
        .lines
        .iter()
        .find(|line| line.segments.iter().any(|segment| segment.text == "x"))
        .expect("the rule's line");
    let on_line: Vec<_> = rule_line.segments.iter().map(|segment| segment.text.as_str()).collect();
    for script in ["i+1", "i", "2"] {
        assert!(
            on_line.contains(&script),
            "{script:?} joins the rule's line: {on_line:?}"
        );
        let count = paragraphs.iter().flat_map(texts).filter(|text| *text == script).count();
        assert_eq!(count, 1, "{script:?} is printed once");
    }
    assert_eq!(
        scripts_of(paragraphs.clone(), "mod p", &AnnotationKind::Subscript),
        ["i+1", "i"]
    );
    assert_eq!(scripts_of(paragraphs, "mod p", &AnnotationKind::Superscript), ["2"]);
}

#[test]
fn the_section_number_meets_its_title_once_the_indices_between_them_leave() {
    let paragraphs = paragraphs_of(rule_page(), 10.92);
    assert!(
        holding(&paragraphs, &["D.3", "Quadratic Congruential Generator II (QCG-II)"]).is_some(),
        "D.3 and its title are one row: {:?}",
        line_texts(&paragraphs)
    );
}

#[test]
fn the_footnotes_keep_their_marks_and_stay_apart() {
    let paragraphs = paragraphs_of(rule_page(), 10.92);
    let twelve = holding(&paragraphs, &["12", "Fishman, G. S. and L. R. Moore (1986)."]);
    let thirteen = holding(
        &paragraphs,
        &["13", "Additional information may be found in Chapter 16."],
    );
    assert!(twelve.is_some() && thirteen.is_some(), "{:?}", line_texts(&paragraphs));
    assert!(
        !texts(twelve.expect("footnote 12")).contains(&"13"),
        "the footnotes are separate: {:?}",
        line_texts(&paragraphs)
    );
}

/// NIST SP 800-22 p. 49's `∇ψ²ₘ = ψ²ₘ − ψ²ₘ₋₁ = Ψ²₃ − Ψ²₂ = 2.8 − 1.2 = 1.6` at its measured
/// geometry, read row by row: the exponents 0.52 em up, the base row, the indices.
fn equation_page() -> Vec<SegmentData> {
    let mut page = vec![segment("For the example in this section,", 108.0, 138.11, 98.04, 10.92)];
    for (x, baseline) in [
        (164.12, 87.45),
        (190.40, 87.45),
        (215.24, 87.45),
        (250.61, 86.89),
        (277.64, 86.89),
    ] {
        page.push(segment("2", x, 3.5, baseline, 7.0));
    }
    for (text, x, width, baseline) in [
        ("∇", 145.44, 8.55, 81.51),
        ("ψ", 153.97, 9.70, 81.20),
        ("=", 172.34, 6.59, 81.51),
        ("ψ", 180.24, 9.70, 81.20),
        ("−", 197.90, 6.59, 81.51),
        ("ψ", 205.09, 9.69, 81.20),
        ("=", 230.14, 6.59, 81.51),
        ("Ψ", 239.73, 9.54, 81.51),
        ("−Ψ", 257.90, 18.41, 81.51),
        ("= 2.8 − 1.2 = 1.6", 285.65, 75.13, 81.51),
    ] {
        page.push(segment(text, x, width, baseline, 12.0));
    }
    for (text, x, width, baseline) in [
        ("3", 248.89, 3.5, 78.51),
        ("2", 276.13, 3.5, 78.51),
        ("m", 164.12, 5.06, 78.04),
        ("m", 190.40, 5.05, 78.04),
        ("m", 215.24, 5.05, 78.04),
        ("−", 220.67, 3.85, 78.04),
        ("1", 224.11, 3.5, 78.04),
    ] {
        page.push(segment(text, x, width, baseline, 7.0));
    }
    page
}

#[test]
fn an_equation_with_its_exponents_and_indices_a_row_away_reads_in_one_piece() {
    let paragraphs = paragraphs_of(equation_page(), 10.92);
    let equation = [
        "∇",
        "ψ",
        "2",
        "m",
        "=",
        "ψ",
        "2",
        "m",
        "−",
        "ψ",
        "2",
        "m",
        "−",
        "1",
        "=",
        "Ψ",
        "3",
        "2",
        "−Ψ",
        "2",
        "2",
        "= 2.8 − 1.2 = 1.6",
    ];
    assert!(
        holding(&paragraphs, &equation).is_some(),
        "the equation reads in one piece: {:?}",
        line_texts(&paragraphs)
    );
    assert_eq!(
        scripts_of(paragraphs, "1.6", &AnnotationKind::Superscript),
        ["2", "2", "2", "2", "2"]
    );
}

#[test]
fn the_later_pieces_of_an_index_read_in_its_subscript() {
    let paragraphs = paragraphs_of(equation_page(), 10.92);
    let subscripts = scripts_of(paragraphs, "1.6", &AnnotationKind::Subscript);
    assert!(
        subscripts
            .iter()
            .any(|script| script.contains('m') && script.ends_with('1')),
        "m−1 is one subscript: {subscripts:?}"
    );
}

/// `z_0` of NIST SP 800-22 p. 115 already follows its base, so its line is left as the grouper
/// built it.
#[test]
fn an_index_that_already_follows_its_base_is_left_in_place() {
    let page = vec![
        segment("Given a seed", 72.0, 56.77, 492.36, 10.92),
        segment("z", 131.56, 4.25, 492.36, 10.92),
        segment("0", 135.84, 3.48, 490.80, 6.96),
        segment(
            ", subsequent numbers are computed based on",
            139.34,
            198.89,
            492.36,
            10.92,
        ),
    ];
    let mut paragraphs = blocks_to_paragraphs(page.clone(), &[(10.92, None)], &[]);
    let before = line_texts(&paragraphs);
    join_stray_scripts(&mut paragraphs);
    assert_eq!(line_texts(&paragraphs), before);
    let paragraphs = paragraphs_of(page, 10.92);
    assert!(
        holding(&paragraphs, &["z", "0", ", subsequent numbers are computed based on"]).is_some(),
        "{:?}",
        line_texts(&paragraphs)
    );
}

/// A footnote mark opens its own line, on its own baseline, at the margin: it hangs on no run's
/// right edge and stays where it is.
#[test]
fn footnote_lines_and_their_marks_are_left_in_place() {
    let page = rule_page()[10..].to_vec();
    let mut paragraphs = blocks_to_paragraphs(page, &[(10.92, None)], &[]);
    let before = line_texts(&paragraphs);
    join_stray_scripts(&mut paragraphs);
    assert_eq!(line_texts(&paragraphs), before);
}

#[test]
fn a_reference_mark_raised_on_prose_stays_inline() {
    let page = vec![
        segment("Additional information may be found in", 72.0, 180.0, 700.0, 10.92),
        segment("13", 252.0, 6.0, 704.4, 6.0),
        segment("the book.", 260.0, 40.0, 700.0, 10.92),
    ];
    let mut paragraphs = blocks_to_paragraphs(page.clone(), &[(10.92, None)], &[]);
    let before = line_texts(&paragraphs);
    join_stray_scripts(&mut paragraphs);
    assert_eq!(line_texts(&paragraphs), before);
    let paragraphs = paragraphs_of(page, 10.92);
    assert!(
        holding(
            &paragraphs,
            &["Additional information may be found in", "13", "the book."]
        )
        .is_some(),
        "{:?}",
        line_texts(&paragraphs)
    );
}

/// A formula `math_latex` rebuilt owns its scripts; a page that holds one is left as is.
#[test]
fn a_page_with_a_rebuilt_formula_is_left_as_is() {
    let open = crate::pdf::native::math_latex::sentinels::INLINE_OPEN;
    let close = crate::pdf::native::math_latex::sentinels::INLINE_CLOSE;
    let mut page = rule_page();
    page.push(segment(&format!("{open}a^2{close}"), 72.0, 20.0, 60.0, 10.92));
    let mut paragraphs = blocks_to_paragraphs(page, &[(10.92, None)], &[]);
    let before = line_texts(&paragraphs);
    join_stray_scripts(&mut paragraphs);
    assert_eq!(line_texts(&paragraphs), before);
}

#[test]
fn an_edge_script_starts_at_its_base_a_little_off_its_line() {
    let psi = segment("ψ", 153.97, 9.70, 81.20, 12.0);
    assert!(is_edge_script_of(&psi, &segment("2", 164.12, 3.5, 87.45, 7.0)));
    assert!(is_edge_script_of(&psi, &segment("m", 164.12, 5.06, 78.04, 7.0)));
    // On the base's line, a whole line away, inside the base, or set at the base's size: no script.
    assert!(!is_edge_script_of(&psi, &segment("2", 164.12, 3.5, 81.6, 7.0)));
    assert!(!is_edge_script_of(&psi, &segment("2", 164.12, 3.5, 69.2, 7.0)));
    assert!(!is_edge_script_of(&psi, &segment("2", 156.0, 3.5, 87.45, 7.0)));
    assert!(!is_edge_script_of(&psi, &segment("2", 164.12, 6.0, 87.45, 12.0)));
    // A drop cap is several times the text beside it.
    let cap = segment("T", 72.0, 20.0, 676.0, 36.0);
    assert!(!is_edge_script_of(&cap, &segment("he", 92.0, 9.0, 688.0, 10.0)));
    // A run of words is not a script.
    assert!(!is_edge_script_of(&psi, &segment("2 is", 164.12, 9.0, 87.45, 7.0)));
}

/// A nested script stack `e^{0123}` of two sizes, set after its base by stack placement, beside an
/// exponent of `y` that reading order set before `y`'s row. The stack is the stack rules' to read:
/// its same-size members, a member of the other size apart, are not pieces of one script. The
/// exponent still joins its base.
#[test]
fn a_script_stack_is_left_to_the_stack_rules_while_an_edge_script_beside_it_joins_its_base() {
    let mut page = vec![segment("e", 100.0, 4.0, 100.0, 10.0)];
    page.extend((0..4).map(|n| {
        let size = if n % 2 == 0 { 7.0 } else { 5.0 };
        segment(&n.to_string(), 104.0 + 3.0 * n as f32, 3.0, 104.2, size)
    }));
    page.push(segment("2", 105.2, 3.5, 64.5, 7.0));
    page.push(segment("y", 100.0, 5.0, 60.0, 10.0));
    page.push(segment("= 1", 110.0, 12.0, 60.0, 10.0));
    let stack = ["e", "0", "1", "2", "3"];

    let paragraphs = blocks_to_paragraphs(page.clone(), &[(10.0, None)], &[]);
    assert!(holding(&paragraphs, &stack).is_some(), "{:?}", line_texts(&paragraphs));
    let mut joined = paragraphs;
    join_stray_scripts(&mut joined);
    assert!(
        holding(&joined, &stack).is_some(),
        "the stack is untouched: {:?}",
        line_texts(&joined)
    );
    assert!(
        holding(&joined, &["y", "2", "= 1"]).is_some(),
        "the exponent joins y: {:?}",
        line_texts(&joined)
    );

    let paragraphs = paragraphs_of(page, 10.0);
    let raised = scripts_of(paragraphs, "= 1", &AnnotationKind::Superscript);
    assert_eq!(
        raised.iter().filter(|script| script.as_str() == "2").count(),
        1,
        "y's exponent is marked once: {raised:?}"
    );
}
