use super::super::{
    TextRepairWitnesses, blocks_to_paragraphs, compute_paragraph_gap_ys, is_edge_script_of, segments_to_paragraphs,
};
use super::*;
use crate::types::document_structure::AnnotationKind;

fn segment(text: &str, x: f32, width: f32, baseline: f32, font_size: f32) -> SegmentData {
    SegmentData {
        vertical_writing: false,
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
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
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

fn tall(text: &str, x: f32, width: f32, baseline: f32, font_size: f32, height: f32) -> SegmentData {
    let mut segment = segment(text, x, width, baseline, font_size);
    segment.height = height;
    segment
}

/// Every superscript and subscript slice of the page's elements, in order.
fn all_scripts(paragraphs: Vec<PdfParagraph>, kind: &AnnotationKind) -> Vec<String> {
    let document = crate::pdf::structure::assembly::assemble_internal_document(
        vec![paragraphs],
        &[],
        None,
        &[],
        &Default::default(),
    );
    document
        .elements
        .iter()
        .flat_map(|element| {
            element
                .annotations
                .iter()
                .filter(|annotation| &annotation.kind == kind)
                .map(|annotation| element.text[annotation.start as usize..annotation.end as usize].to_string())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// arXiv 2403.02894 p. 4 sets `Ent(X̂)` with brackets 20.8 pt tall beside 13 pt text, and NIST SP
/// 800-22 p. 33 `(1 − 0.2888·2)` with a 15.8 pt bracket over a 13.3 pt digit: the text after a
/// bracket is not its script. A word is not a script either, nor a lone comma.
#[test]
fn a_bracket_a_word_and_a_comma_take_no_part_in_edge_scripts() {
    let bracket = tall("(", 156.33, 3.30, 465.0, 13.0, 20.80);
    let text = segment("X", 160.46, 7.24, 467.4, 9.0);
    assert!(!is_edge_script_of(&bracket, &text), "a stretched bracket is no base");
    let open = segment("(", 162.46, 5.27, 288.0, 16.0);
    assert!(!is_edge_script_of(&open, &segment("1", 164.89, 6.0, 290.0, 12.0)));
    let x = segment("x", 100.0, 5.0, 500.0, 12.0);
    assert!(
        !is_edge_script_of(&x, &segment("Mean", 105.0, 20.0, 505.0, 8.0)),
        "a word"
    );
    assert!(!is_edge_script_of(&x, &segment(",", 105.0, 2.0, 498.0, 8.0)), "a comma");
    assert!(
        is_edge_script_of(&x, &segment("nd", 105.0, 6.0, 505.0, 8.0)),
        "a two-letter suffix"
    );
}

/// NIST SP 811 p. 18's units column: each row's exponent starts where the `m` of its own row ends,
/// and the row above, 1.05 em up, has an `m` ending at the same x. An exponent sits at most a third
/// of an em below a base, so it hangs on its own row's `m`.
#[test]
fn an_exponent_in_a_column_of_units_hangs_on_its_own_row() {
    let page = [
        segment("m", 383.40, 7.80, 513.1, 10.9),
        segment("−1", 391.14, 6.90, 517.4, 7.0),
        segment("m", 383.40, 7.80, 501.6, 10.9),
        segment("2", 391.14, 3.24, 505.9, 7.0),
    ];
    let segments: Vec<&SegmentData> = page.iter().collect();
    assert_eq!(script_parents(&segments), [None, Some(0), None, Some(2)]);
}

/// arXiv 2403.02894 p. 2's `πτ²`: the exponent starts at `τ`'s right edge, past the end of the
/// italic `jk` before it. The nearest edge decides the base.
#[test]
fn a_script_hangs_on_the_run_whose_edge_it_touches() {
    let page = [
        segment("jk", 222.26, 19.0, 210.6, 11.0),
        segment("τ", 238.87, 4.34, 210.6, 11.0),
        segment("2", 243.30, 2.85, 215.4, 7.0),
    ];
    let segments: Vec<&SegmentData> = page.iter().collect();
    assert_eq!(script_parents(&segments), [None, None, Some(1)]);
    let crowded = [
        segment("k", 222.26, 20.5, 210.6, 11.0),
        segment("τ", 238.87, 4.34, 210.6, 11.0),
        segment("2", 243.30, 2.85, 215.4, 7.0),
    ];
    let segments: Vec<&SegmentData> = crowded.iter().collect();
    assert_eq!(script_parents(&segments), [None, None, None], "two edges equally near");
}

/// NIST SP 800-22 p. 67's exponent `2^{r(Q+M−r)−MQ}` at its measured geometry: three touching runs
/// whose text is longer than one script. None of it moves, so it is never split.
#[test]
fn a_long_exponent_set_in_touching_runs_is_left_whole() {
    let page = [
        segment("2", 236.67, 6.0, 182.4, 12.0),
        segment("r(Q", 243.17, 10.43, 188.0, 7.0),
        segment("+M", 254.54, 10.34, 188.0, 7.0),
        segment("−r)−MQ", 266.54, 25.27, 188.0, 7.0),
    ];
    let segments: Vec<&SegmentData> = page.iter().collect();
    assert_eq!(script_parents(&segments), [None, None, None, None]);
}

/// A run of script-size text too long for one script is refused whole, neither moved nor marked in
/// part.
#[test]
fn an_exponent_longer_than_one_script_is_refused_whole() {
    let mut page = vec![segment("2", 100.0, 5.0, 300.0, 10.0)];
    for (text, x, width) in [
        ("r", 105.0, 3.5),
        ("(Q", 108.5, 7.0),
        ("+M", 115.5, 8.0),
        ("−r)", 123.5, 7.5),
        ("−MQ", 131.0, 12.0),
    ] {
        page.push(segment(text, x, width, 304.5, 7.0));
    }
    let segments: Vec<&SegmentData> = page.iter().collect();
    assert!(script_parents(&segments).iter().all(Option::is_none));
    let paragraphs = paragraphs_of(page, 10.0);
    assert!(all_scripts(paragraphs, &AnnotationKind::Superscript).is_empty());
}

/// NIST SP 800-22 p. 74 marks the `m` after a tall bracket as an exponent; the comma and the `n`
/// after it are text of the line and take no markup from it.
#[test]
fn markup_on_a_brackets_script_does_not_spread_to_the_text_after_it() {
    let page = vec![
        tall("(", 100.0, 3.3, 100.0, 10.0, 20.7),
        segment("m", 103.4, 5.0, 103.0, 7.0),
        segment(",", 108.5, 1.8, 103.0, 7.0),
        segment("n", 110.4, 3.5, 103.0, 7.0),
        tall(")", 114.0, 3.3, 100.0, 10.0, 20.7),
    ];
    let raised = all_scripts(paragraphs_of(page, 10.0), &AnnotationKind::Superscript);
    assert!(
        raised
            .iter()
            .all(|script| !script.contains(',') && !script.contains('n')),
        "{raised:?}"
    );
}

/// NIST SP 800-22 p. 49's `v_{i₁…iₘ}`: the scripts of `v` already sit on its line in x order, with a
/// run that is no script of `v` between them. The line is left as the grouper built it.
#[test]
fn scripts_already_on_their_bases_line_keep_its_order() {
    let page = vec![
        segment("v", 100.0, 5.0, 100.0, 10.0),
        segment("i", 105.1, 2.0, 98.0, 7.0),
        segment("1", 107.1, 1.5, 102.4, 4.5),
        segment("m", 108.7, 5.0, 98.0, 7.0),
    ];
    let mut paragraphs = blocks_to_paragraphs(page, &[(10.0, None)], &[]);
    let before = line_texts(&paragraphs);
    assert_eq!(before, [[["v", "i", "1", "m"]]], "one line in x order");
    join_stray_scripts(&mut paragraphs);
    assert_eq!(line_texts(&paragraphs), before);
}

/// NTRS 20040081236 p. 13: display equation (1) ends in its number, without a full stop, and the
/// exponent of `10⁶`, raised 0.45 em, was a paragraph of its own between it and "per degree.". The
/// exponent joins the equation, and the equation still does not run into the prose after it.
#[test]
fn a_display_equation_stays_apart_from_the_prose_its_stray_exponent_stood_before() {
    let page = vec![
        segment(
            "the lift-curve slope for this airfoil should be expressed as",
            315.0,
            135.26,
            467.0,
            10.0,
        ),
        segment("βC = 0.1025 + 0.00485 Log(Re/10", 354.87, 146.32, 447.5, 10.0),
        segment(")", 506.47, 3.33, 447.5, 10.0),
        segment("(1)", 537.0, 11.66, 447.5, 10.0),
        segment("6", 501.72, 3.5, 452.0, 7.0),
        segment(
            "per degree. For the drag-coefficient data obtained with a",
            315.0,
            227.71,
            425.5,
            10.0,
        ),
    ];
    let paragraphs = paragraphs_of(page, 10.0);
    let equation = holding(&paragraphs, &["βC = 0.1025 + 0.00485 Log(Re/10", "6"]).expect("the exponent joins 10");
    assert!(
        !texts(equation).contains(&"per degree. For the drag-coefficient data obtained with a"),
        "{:?}",
        line_texts(&paragraphs)
    );
}

#[test]
fn inline_math_never_crosses_an_emphasis_boundary() {
    use crate::types::document_structure::TextAnnotation;
    let italic = |start: u32, end: u32| TextAnnotation {
        start,
        end,
        kind: AnnotationKind::Italic,
    };
    // `*cn n* =1 *N*`: a span from the second `n` to `N` would open inside the first italic run.
    let annotations = [italic(0, 4), italic(8, 9)];
    assert!(crate::pdf::structure::assembly::crosses_emphasis(&annotations, 3, 9));
    assert!(!crate::pdf::structure::assembly::crosses_emphasis(&annotations, 5, 7));
    assert!(!crate::pdf::structure::assembly::crosses_emphasis(&annotations, 0, 9));
}

/// The superscripts of the page, each with its spaces removed.
fn raised_texts(page: Vec<SegmentData>, body_size: f32) -> Vec<String> {
    all_scripts(paragraphs_of(page, body_size), &AnnotationKind::Superscript)
        .into_iter()
        .map(|script| script.split_whitespace().collect())
        .collect()
}

/// A run of a script: its text, x and width.
type ScriptRun = (&'static str, f32, f32);
/// A base with its text, x and width, the runs of its exponent, and the exponent's text.
type ExponentCase = (&'static str, f32, f32, &'static [ScriptRun], &'static str);

/// NTRS 20040081236 p. 36 equations (17) and (18) and p. 13 equations (1) to (3): exponents set in
/// several runs (`0`, `.`, `08`) right after their base, which the grouper already keeps in the
/// base's paragraph. They are marked whole and none of their runs moves.
#[test]
fn exponents_set_in_several_runs_beside_their_base_read_whole() {
    let cases: [ExponentCase; 5] = [
        (
            "Re",
            432.53,
            11.11,
            &[("0", 444.22, 3.5), (".", 447.72, 1.75), ("08", 449.47, 7.0)],
            "0.08",
        ),
        (
            "Re",
            434.53,
            11.11,
            &[("0", 446.22, 3.5), (".", 449.72, 1.75), ("2", 451.47, 3.5)],
            "0.2",
        ),
        (
            "Re",
            462.50,
            11.11,
            &[
                ("−", 474.28, 3.84),
                ("0", 478.09, 3.5),
                (".", 481.59, 1.75),
                ("15", 483.34, 7.0),
            ],
            "−0.15",
        ),
        (
            "Re)",
            460.59,
            14.44,
            &[("2", 475.31, 3.5), (".", 478.81, 1.75), ("58", 480.56, 7.0)],
            "2.58",
        ),
        ("10", 491.19, 10.0, &[("6", 501.72, 3.5)], "6"),
    ];
    for (base, x, width, runs, expected) in cases {
        let mut page = vec![segment("C = 0.017 + Log", 340.0, x - 342.0, 277.0, 10.0)];
        page.push(segment(base, x, width, 277.0, 10.0));
        let end = runs.iter().map(|&(_, x, width)| x + width).fold(0.0, f32::max);
        page.extend(runs.iter().map(|&(text, x, width)| segment(text, x, width, 280.0, 7.0)));
        page.push(segment("(17)", end + 60.0, 16.66, 277.0, 10.0));
        let mut texts_in_order = vec![base];
        texts_in_order.extend(runs.iter().map(|&(text, _, _)| text));
        let paragraphs = paragraphs_of(page.clone(), 10.0);
        assert!(
            holding(&paragraphs, &texts_in_order).is_some(),
            "{expected}: {:?}",
            line_texts(&paragraphs)
        );
        assert_eq!(raised_texts(page, 10.0), [expected], "{expected}");
    }
}

/// NIST SP 800-22 p. 81's `ApEn(m) = Φ^{(m)} − Φ^{(m+1)}` at its measured geometry (Φ at 12 pt, the
/// exponents at 7 pt, 0.45 em up, set one glyph a run). Each exponent moves and reads whole,
/// brackets included.
#[test]
fn a_bracketed_exponent_set_glyph_by_glyph_reads_whole() {
    let mut page = vec![
        segment("=", 296.32, 6.58, 231.33, 12.01),
        segment("Φ", 305.32, 9.15, 231.33, 12.01),
    ];
    for (text, x, width) in [("(", 314.31, 2.33), ("m", 317.31, 5.06), (")", 323.19, 2.33)] {
        page.push(segment(text, x, width, 236.72, 7.0));
    }
    page.push(segment("−", 328.18, 6.59, 231.33, 12.01));
    page.push(segment("Φ", 336.68, 9.15, 231.33, 12.01));
    for (text, x, width) in [
        ("(", 345.68, 2.33),
        ("m", 348.68, 5.05),
        ("+", 354.68, 3.84),
        ("1", 358.17, 3.5),
        (")", 361.55, 2.33),
    ] {
        page.push(segment(text, x, width, 236.72, 7.0));
    }
    assert_eq!(raised_texts(page, 12.0), ["(m)", "(m+1)"]);
}

/// NIST SP 811 p. 18's `m · m⁻¹ · s⁻²`: the exponent `−2` of `s` is set as a minus run and a digit
/// run. The two move together onto `s`, and never onto the row's first `m`, even when that run's
/// reported extent reaches past the rest of the row.
#[test]
fn a_signed_exponent_set_in_two_runs_hangs_on_its_own_base_whole() {
    let row = |first_width: f32| {
        [
            segment("m ", 383.40, first_width, 513.1, 10.9),
            segment("·", 393.65, 2.79, 513.1, 10.9),
            segment("m", 399.00, 7.79, 513.1, 10.9),
            segment("·", 416.11, 2.78, 513.1, 10.9),
            segment("s", 421.39, 3.90, 513.1, 10.9),
            segment("−", 425.28, 3.60, 517.4, 7.0),
            segment("2", 428.88, 3.30, 517.4, 7.0),
        ]
    };
    let page = row(7.8);
    let segments: Vec<&SegmentData> = page.iter().collect();
    assert_eq!(
        script_parents(&segments),
        [None, None, None, None, None, Some(4), Some(4)]
    );
    let wide = row(45.5);
    let segments: Vec<&SegmentData> = wide.iter().collect();
    assert!(
        script_parents(&segments).iter().all(|parent| *parent != Some(0)),
        "a run read across the row carries no script"
    );
}

/// arXiv 2403.00970 p. 3 draws an integral as a `Z` from a math extension font, sunk below the
/// text beside it; its lower limit is no exponent of it.
#[test]
fn a_glyph_sunk_below_its_line_carries_no_script() {
    let page = [
        segment("lim sup", 120.0, 30.0, 640.0, 10.0),
        segment("Z", 191.04, 6.22, 636.5, 10.0),
        segment("0", 197.52, 4.13, 639.6, 7.0),
        segment("N", 205.0, 7.0, 640.0, 10.0),
    ];
    let segments: Vec<&SegmentData> = page.iter().collect();
    assert_eq!(script_parents(&segments)[2], None);
}

/// NIST SP 800-22 p. 74 sets the paren of `P(U = 3)` at 13.55 pt in a 12 pt row. The row's dominant
/// size is 12 pt, so the row break a stray exponent left under it still keeps the next body row
/// ("when …") out of it.
#[test]
fn an_oversized_bracket_does_not_lift_a_rows_size_against_its_neighbour() {
    let page = vec![
        segment("P", 72.0, 7.0, 500.0, 12.0),
        segment("(", 79.0, 4.5, 500.0, 13.55),
        segment("U = 3) = x", 84.0, 60.0, 500.0, 12.0),
        segment("2", 144.2, 3.5, 505.5, 7.0),
        segment("when the test is done on the whole", 72.0, 180.0, 470.0, 12.0),
    ];
    let mut paragraphs = blocks_to_paragraphs(page.clone(), &[(12.0, None)], &[]);
    assert!(
        !join_stray_scripts(&mut paragraphs).is_empty(),
        "the stray left a row break"
    );
    let paragraphs = paragraphs_of(page, 12.0);
    let row = holding(&paragraphs, &["U = 3) = x", "2"]).expect("the exponent joins x");
    assert!(
        !texts(row).contains(&"when the test is done on the whole"),
        "{:?}",
        line_texts(&paragraphs)
    );
}

/// arXiv 2403.00970 p. 3 at its measured geometry: integrals drawn as `Z` from a math extension
/// font, hoisted 1.4 em above their rows. The first row's lower limit `0` ends up 0.58 em above the
/// second row's integral, at its right edge; neither integral carries its limits as scripts.
#[test]
fn an_integral_hoisted_above_its_row_carries_no_script() {
    let page = [
        segment("−", 183.24, 6.10, 628.92, 9.96),
        segment("Z", 191.04, 6.22, 642.84, 9.96),
        segment("v", 201.24, 3.72, 639.96, 7.57),
        segment("0", 197.52, 4.13, 619.56, 7.57),
        segment("N", 207.00, 7.69, 628.92, 9.96),
        segment("−", 183.12, 6.10, 599.88, 9.96),
        segment("Z", 190.92, 6.22, 613.80, 9.96),
        segment("v", 201.12, 3.72, 610.92, 7.57),
        segment("N", 206.88, 7.69, 599.88, 9.96),
    ];
    let segments: Vec<&SegmentData> = page.iter().collect();
    assert!(
        script_parents(&segments).iter().all(Option::is_none),
        "{:?}",
        script_parents(&segments)
    );
}

/// NIST SP 811 p. 18's `s⁻²`: the exponent opens with a wide minus run, so its digit starts 3.6 pt
/// past the base's edge. The minus is placed at the edge, and the unit reads as one superscript
/// with no space before it.
#[test]
fn a_minus_led_exponent_reads_as_one_superscript() {
    let page = vec![
        segment("m · kg ·", 383.40, 37.0, 513.1, 10.9),
        segment("s", 421.39, 3.90, 513.1, 10.9),
        segment("−", 425.28, 3.60, 517.4, 7.0),
        segment("2", 428.88, 3.30, 517.4, 7.0),
    ];
    let paragraphs = paragraphs_of(page, 10.9);
    let document = crate::pdf::structure::assembly::assemble_internal_document(
        vec![paragraphs.clone()],
        &[],
        None,
        &[],
        &Default::default(),
    );
    assert!(
        document.elements.iter().any(|element| element.text.contains("s−2")),
        "{:?}",
        document
            .elements
            .iter()
            .map(|element| &element.text)
            .collect::<Vec<_>>()
    );
    assert_eq!(all_scripts(paragraphs, &AnnotationKind::Superscript), ["−2"]);
}

/// arXiv 2403.00970 p. 3 rows 5 and 6 at their measured geometry: each integral `Z` has a bracket
/// piece `ï` touching it on its own baseline and the fraction `1/v` of its row beside it. The
/// touching piece makes no line, so both integrals are displaced, and row 5's lower limit `0`,
/// 0.58 em above row 6's integral at its right edge, stays with its row.
#[test]
fn a_bracket_piece_touching_an_integral_does_not_seat_it_on_a_line() {
    let mut page = Vec::new();
    for (shift, upper) in [(0.0, true), (-29.04, false)] {
        let row =
            |text: &str, x: f32, width: f32, baseline: f32, size: f32| segment(text, x, width, baseline + shift, size);
        page.push(row("u p", 100.44, 11.85, 628.92, 9.96));
        page.push(row("1", 114.72, 5.43, 635.64, 9.96));
        page.push(row("v", 114.60, 4.89, 622.08, 9.96));
        page.push(row("ï", 122.40, 4.98, 642.36, 9.96));
        page.push(row("Z", 127.44, 6.22, 642.84, 9.96));
        page.push(row("v", 137.64, 3.72, 639.96, 7.57));
        if upper {
            page.push(row("0", 133.92, 4.13, 619.56, 7.57));
        }
        page.push(row("N", 143.40, 7.69, 628.92, 9.96));
    }
    let segments: Vec<&SegmentData> = page.iter().collect();
    let zero = page
        .iter()
        .position(|segment| segment.text == "0")
        .expect("the lower limit");
    assert_eq!(script_parents(&segments)[zero], None, "{:?}", script_parents(&segments));
}

/// NIST SP 800-22 p. 74's `λ(e^t − 1)` at its measured geometry: the 12 pt `e` sits 2 pt above the
/// 15 pt bracket, which the single-mark rule reads as a script, and carries the 7 pt exponent `t`.
/// The `e` is the full-size base: only the `t` is marked.
#[test]
fn a_full_size_glyph_carrying_an_exponent_is_not_itself_marked() {
    let page = vec![
        segment("λ", 325.95, 8.38, 533.67, 12.0),
        segment("(", 332.83, 4.0, 531.67, 15.0),
        segment("e", 336.83, 5.33, 533.67, 12.0),
        segment("t", 342.83, 1.95, 539.04, 7.0),
        segment("−", 348.33, 6.59, 533.67, 12.0),
        segment("1", 355.83, 6.0, 533.67, 12.0),
        segment(")", 360.70, 4.0, 531.67, 15.0),
    ];
    assert_eq!(raised_texts(page, 12.0), ["t"]);
}

/// NIST SP 800-22 p. 74's `(M − m + 1)·2^{−m}`: the 12 pt `2` follows a larger closing bracket and
/// carries the 7 pt `−m`. The bracket here is set at 14.5 pt, where the single-mark rule reads the
/// `2` as its script; the `2` stays plain and only `−m` is raised.
#[test]
fn a_full_size_digit_after_a_bracket_keeps_its_own_exponent_apart() {
    let page = vec![
        segment("(M − m + 1", 100.02, 50.89, 481.17, 12.016),
        segment(")", 150.91, 4.0, 480.17, 14.5),
        segment("2", 154.79, 6.0, 481.17, 12.016),
        segment("−", 160.79, 3.85, 486.56, 7.01),
        segment("m", 165.29, 5.06, 486.56, 7.01),
        segment("→ λ > 0", 174.30, 39.0, 481.17, 12.016),
    ];
    assert_eq!(raised_texts(page, 12.0), ["−m"]);
}

/// NIST SP 811 p. 18's `rad/s²` row at its measured geometry, read as one paragraph whose second
/// line holds every exponent of the row: the symbol cell's `2` and the expression's `−1`, `−2`,
/// `−2`. None of them is read as a script where it stands, so each moves onto its base.
#[test]
fn unmarked_exponents_on_a_later_line_of_their_bases_paragraph_join_their_bases() {
    let base_row = vec![
        segment("rad/s", 320.40, 19.50, 478.32, 10.02),
        segment("m", 383.40, 7.80, 478.32, 10.02),
        segment("·", 393.66, 2.79, 478.32, 10.02),
        segment("m", 399.01, 7.79, 478.32, 10.02),
        segment("·", 416.11, 2.78, 478.32, 10.02),
        segment("s", 421.39, 3.90, 478.32, 10.02),
        segment("=", 434.70, 5.65, 478.32, 10.02),
        segment("s", 442.87, 3.90, 478.32, 10.02),
    ];
    let exponents = vec![
        segment("2", 339.90, 3.24, 482.82, 6.48),
        segment("−", 406.68, 3.65, 482.82, 6.48),
        segment("1", 410.34, 3.24, 482.82, 6.48),
        segment("−", 425.28, 3.65, 482.82, 6.48),
        segment("2", 428.94, 3.24, 482.82, 6.48),
        segment("−", 446.76, 3.65, 482.82, 6.48),
        segment("2", 450.42, 3.24, 482.82, 6.48),
    ];
    let mut paragraphs = blocks_to_paragraphs(base_row, &[(10.02, None)], &[]);
    assert_eq!(paragraphs.len(), 1, "{:?}", line_texts(&paragraphs));
    paragraphs[0].lines.push(crate::pdf::structure::types::PdfLine {
        segments: exponents,
        native_scripts: Vec::new(),
        baseline_y: Some(482.82),
        dominant_font_size: 6.48,
        is_bold: false,
        is_monospace: false,
        end: Default::default(),
    });
    join_stray_scripts(&mut paragraphs);
    assert_eq!(
        line_texts(&paragraphs),
        [[[
            "rad/s", "2", "m", "·", "m", "−", "1", "·", "s", "−", "2", "=", "s", "−", "2"
        ]]]
    );
    assert_eq!(
        all_scripts(paragraphs, &AnnotationKind::Superscript)
            .into_iter()
            .map(|script| script.split_whitespace().collect::<String>())
            .collect::<Vec<_>>(),
        ["2", "−1", "−2", "−2"]
    );
}

/// NIST SP 800-22 p. 49's `v_{i₁…iₘ}`: the 7.996 pt `i` sits 2.5 pt below the 9.995 pt `v`, exactly
/// four fifths of its size, and carries the 4.997 pt `1`. It follows a letter, not a bracket, so it
/// keeps its subscript, and the `1` reads with it.
#[test]
fn a_script_carrying_its_own_index_after_a_letter_stays_a_script() {
    let page = vec![
        segment("v", 378.78, 5.32, 521.03, 9.995),
        segment("i", 384.28, 2.22, 518.53, 7.996),
        segment("1", 386.21, 2.50, 516.53, 4.997),
    ];
    let lowered: Vec<String> = all_scripts(paragraphs_of(page, 9.995), &AnnotationKind::Subscript)
        .into_iter()
        .map(|script| script.split_whitespace().collect())
        .collect();
    assert_eq!(lowered, ["i1"]);
}

/// NIST SP 800-22 p. 33 at its measured geometry: the second `(F_{M−1} − 0.5776N)` is a numerator,
/// and the fraction's `+` sits 0.69 em below it, beside `F`. The `(` touching `F` seats it on its
/// line, so `F` is no displaced glyph and its index `M−1` joins it.
#[test]
fn a_bracket_touching_a_numerators_letter_seats_it_on_its_line() {
    let page = [
        segment("+", 251.52, 6.59, 354.14, 11.994),
        segment("(", 261.24, 4.0, 362.38, 11.994),
        segment("F", 265.93, 7.33, 362.38, 11.994),
        segment("M", 273.27, 5.83, 359.38, 6.996),
        segment("−", 280.74, 3.84, 359.38, 6.996),
        segment("1", 284.37, 3.50, 359.38, 6.996),
        segment("−", 291.33, 6.59, 362.38, 11.994),
    ];
    let segments: Vec<&SegmentData> = page.iter().collect();
    assert_eq!(
        script_parents(&segments),
        [None, None, None, Some(2), Some(2), Some(2), None]
    );
}

/// NIST SP 811 p. 18's `W/m²` row at its measured geometry: the ` kg ` run is reported across the
/// `·` and ` s` after it, past the exponent's start. A run overlapping the base itself is an extent
/// artifact, not text over the script, so the `−3` set beside ` s` in its own paragraph joins it.
#[test]
fn a_run_reported_across_the_base_does_not_keep_its_exponent_off_the_line() {
    let base_row = vec![
        segment("W/m", 320.39, 20.18, 466.86, 10.02),
        segment(" kg ", 343.62, 89.58, 466.86, 10.02),
        segment("·", 395.94, 2.79, 466.86, 10.02),
        segment(" s", 398.70, 6.43, 466.86, 10.02),
    ];
    let exponent = vec![
        segment("−", 405.12, 3.65, 471.36, 6.48),
        segment("3", 408.78, 3.24, 471.36, 6.48),
    ];
    let page: Vec<SegmentData> = base_row.iter().chain(&exponent).cloned().collect();
    let segments: Vec<&SegmentData> = page.iter().collect();
    assert_eq!(script_parents(&segments), [None, None, None, None, Some(3), Some(3)]);
    let mut paragraphs = blocks_to_paragraphs(base_row, &[(10.02, None)], &[]);
    paragraphs.extend(blocks_to_paragraphs(exponent, &[(10.02, None)], &[]));
    assert_eq!(paragraphs.len(), 2, "{:?}", line_texts(&paragraphs));
    join_stray_scripts(&mut paragraphs);
    assert_eq!(line_texts(&paragraphs), [[["W/m", " kg ", "·", " s", "−", "3"]]]);
}

/// A full-size run of the base's line that starts in the gap before the script and covers its
/// start, overlapping the base by less than the edge margin, is text over the script: the script
/// is refused. Without that run it hangs on the base.
#[test]
fn a_run_covering_the_scripts_start_beside_its_base_refuses_the_script() {
    let base = segment("s", 100.0, 4.0, 300.0, 10.0);
    let script = segment("2", 106.0, 3.0, 304.5, 7.0);
    let lone = [base.clone(), script.clone()];
    let segments: Vec<&SegmentData> = lone.iter().collect();
    assert_eq!(script_parents(&segments), [None, Some(0)]);
    let covered = [base, segment("kg", 103.4, 10.0, 300.0, 10.0), script];
    let segments: Vec<&SegmentData> = covered.iter().collect();
    assert_eq!(script_parents(&segments), [None, None, None]);
}

/// NIST SP 811 p. 18's `m⁻¹` cell at its measured geometry: the producer pads ` m` with 4.2769 Tc,
/// so its advance runs from 338.04 to 434.05, while the `m` glyph ends at 391.20, where the raised
/// `−1` starts. `ink` is the glyph range the extractor measured, or none.
fn padded_unit_cell(ink: Option<(f32, f32)>) -> Vec<SegmentData> {
    let mut base = segment(" m", 338.04, 96.01, 386.34, 10.02);
    base.set_ink_x_range(ink);
    vec![
        base,
        segment("−", 391.14, 3.65, 390.84, 6.48),
        segment("1", 394.80, 3.24, 390.84, 6.48),
    ]
}

#[test]
fn an_exponent_hangs_on_the_ink_of_a_base_padded_past_it() {
    let page = padded_unit_cell(Some((383.40, 391.20)));
    let segments: Vec<&SegmentData> = page.iter().collect();
    assert_eq!(script_parents(&segments), [None, Some(0), Some(0)]);

    let (base, exponent) = page.split_at(1);
    let mut paragraphs = blocks_to_paragraphs(base.to_vec(), &[(10.02, None)], &[]);
    paragraphs.extend(blocks_to_paragraphs(exponent.to_vec(), &[(10.02, None)], &[]));
    assert_eq!(paragraphs.len(), 2, "{:?}", line_texts(&paragraphs));
    join_stray_scripts(&mut paragraphs);
    assert_eq!(line_texts(&paragraphs), [[[" m", "−", "1"]]]);
}

#[test]
fn a_base_without_measured_ink_keeps_its_advance_edge() {
    let page = padded_unit_cell(None);
    let segments: Vec<&SegmentData> = page.iter().collect();
    assert_eq!(script_parents(&segments), [None, None, None]);

    let mut moved = padded_unit_cell(Some((383.40, 391.20)));
    moved[0].x += 0.5;
    let segments: Vec<&SegmentData> = moved.iter().collect();
    assert_eq!(
        script_parents(&segments),
        [None, None, None],
        "ink measured for another extent is not read"
    );
}

/// The `m⁻¹` cell once the join has set its exponent after ` m`: the markup reads the `−1` as a
/// superscript of `m` from the glyph's edge, and with no measured ink the padded advance keeps it
/// unmarked, as before.
#[test]
fn an_exponent_at_the_ink_edge_of_a_padded_base_reads_as_its_superscript() {
    let page = padded_unit_cell(Some((383.40, 391.20)));
    let (base, exponent) = page.split_at(1);
    let mut paragraphs = blocks_to_paragraphs(base.to_vec(), &[(10.02, None)], &[]);
    paragraphs.extend(blocks_to_paragraphs(exponent.to_vec(), &[(10.02, None)], &[]));
    join_stray_scripts(&mut paragraphs);
    assert_eq!(line_texts(&paragraphs), [[[" m", "−", "1"]]]);
    let raised = |paragraphs: Vec<PdfParagraph>| -> Vec<String> {
        all_scripts(paragraphs, &AnnotationKind::Superscript)
            .into_iter()
            .map(|script| script.split_whitespace().collect())
            .collect()
    };
    assert_eq!(raised(paragraphs.clone()), ["−1"]);

    let mut unmeasured = paragraphs;
    unmeasured[0].lines[0].segments[0].set_ink_x_range(None);
    assert_eq!(raised(unmeasured), Vec::<String>::new());
}

/// A kept boundary holds the last segment of the paragraph before it and the first segment of the one after
/// it: a pair that differs in either paragraph is not kept apart.
#[test]
fn a_kept_boundary_names_both_paragraphs_it_lies_between() {
    let page = vec![
        segment("first paragraph", 40.0, 90.0, 700.0, 11.0),
        segment("second paragraph", 40.0, 90.0, 600.0, 11.0),
        segment("third paragraph", 40.0, 90.0, 500.0, 11.0),
    ];
    let gaps = compute_paragraph_gap_ys(&page);
    let paragraphs = blocks_to_paragraphs(page, &[(11.0, None)], &gaps);
    assert_eq!(paragraphs.len(), 3, "three paragraphs far apart");
    let last_of_first = paragraphs[0].lines[0].segments.last().expect("a segment");
    let first_of_second = paragraphs[1].lines[0].segments.first().expect("a segment");
    let kept = [RowBreak::between(last_of_first, first_of_second)];

    assert!(keeps_apart(&kept, &paragraphs[0], &paragraphs[1]));
    assert!(
        !keeps_apart(&kept, &paragraphs[0], &paragraphs[2]),
        "another paragraph after"
    );
    assert!(
        !keeps_apart(&kept, &paragraphs[2], &paragraphs[1]),
        "another paragraph before"
    );
}
