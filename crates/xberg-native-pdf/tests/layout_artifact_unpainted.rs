//! Text under a `/Layout` artifact tag that the page does not paint stays in a raw read, with a type of its own, so that a
//! caller who filters on the artifact type leaves it out and the span and character reads hold the same text.

use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::extractors::text::{ArtifactType, PaginationSubtype};

const HIDDEN: &str = "Hidden marigold";
const CLIP_ONLY: &str = "Clipmode zinnia";
const SHOWN: &str = "Shown aster";

/// A one-page PDF with one `/Layout` line for each render mode: invisible, clip only and filled.
fn pdf() -> Vec<u8> {
    let content: String = [(3, 700, HIDDEN), (7, 660, CLIP_ONLY), (0, 620, SHOWN)]
        .iter()
        .map(|(mode, y, text)| {
            format!("/Artifact << /Type /Layout >> BDC\nq BT {mode} Tr /F1 11 Tf 72 {y} Td ({text}) Tj ET Q\nEMC\n")
        })
        .collect();
    pdf_of(&content)
}

/// The spans of one `/Layout` text object that shows `operators` from one start point.
fn layout_line(operators: &str) -> Vec<(String, Option<ArtifactType>)> {
    spans_of(&format!(
        "/Artifact << /Type /Layout >> BDC\nq BT /F1 11 Tf 72 700 Td {operators} ET Q\nEMC\n"
    ))
}

/// The spans of a page that holds `content`, without the blank ones.
fn spans_of(content: &str) -> Vec<(String, Option<ArtifactType>)> {
    let document = PdfDocument::from_bytes(pdf_of(content)).expect("the fixture opens");
    let spans = document.extract_spans(0).expect("page 0 reads");
    spans
        .into_iter()
        .filter(|span| !span.text.trim().is_empty())
        .map(|span| (span.text.trim().to_string(), span.artifact_type))
        .collect()
}

fn pdf_of(content: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut out = String::from("%PDF-1.6\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    out.into_bytes()
}

#[test]
fn a_raw_read_holds_unpainted_layout_text_with_its_own_type() {
    let document = PdfDocument::from_bytes(pdf()).expect("the fixture opens");
    let spans = document.extract_spans(0).expect("page 0 reads");
    let tag_of = |text: &str| {
        spans
            .iter()
            .find(|span| span.text == text)
            .unwrap_or_else(|| panic!("{text:?} is in the raw read: {spans:?}"))
            .artifact_type
            .clone()
    };
    assert_eq!(tag_of(HIDDEN), Some(ArtifactType::UnpaintedLayout));
    assert_eq!(tag_of(CLIP_ONLY), Some(ArtifactType::UnpaintedLayout));
    assert_eq!(tag_of(SHOWN), Some(ArtifactType::Layout));
}

/// A render mode change does not end a run of `Tj` strings by itself, so the invisible space that some producers
/// show before a line would give the line its mode.
#[test]
fn shown_text_after_an_invisible_space_stays_layout_text() {
    let spans = layout_line("3 Tr ( ) Tj 0 Tr (Shown after space) Tj");

    assert_eq!(spans, [("Shown after space".to_string(), Some(ArtifactType::Layout))]);
}

#[test]
fn unpainted_text_after_shown_text_has_its_own_type() {
    let spans = layout_line("0 Tr (Shown first ) Tj 3 Tr (hidden tail) Tj");

    assert_eq!(
        spans,
        [
            ("Shown first".to_string(), Some(ArtifactType::Layout)),
            ("hidden tail".to_string(), Some(ArtifactType::UnpaintedLayout)),
        ]
    );
}

/// Bold by outline changes between fill and fill-and-stroke inside a word. Both modes paint, so the run goes on.
#[test]
fn a_change_between_painting_modes_keeps_one_word() {
    let spans = layout_line("0 Tr (Out) Tj 2 Tr (lined) Tj 1 Tr (word) Tj");

    assert_eq!(spans, [("Outlinedword".to_string(), Some(ArtifactType::Layout))]);
}

/// Two text arrays are two runs that the span merge would join, and a joined span has one tag.
#[test]
fn unpainted_and_shown_runs_do_not_join() {
    let spans = layout_line("3 Tr [(Hidden head )] TJ 0 Tr [(shown tail)] TJ");

    assert_eq!(
        spans,
        [
            ("Hidden head".to_string(), Some(ArtifactType::UnpaintedLayout)),
            ("shown tail".to_string(), Some(ArtifactType::Layout)),
        ]
    );
}

/// Mode 7 adds the text to the clip path and paints nothing, as mode 3 does.
#[test]
fn a_change_to_clip_only_text_inside_a_run_ends_the_run() {
    let spans = layout_line("0 Tr (Shown first ) Tj 7 Tr (clip tail) Tj");

    assert_eq!(
        spans,
        [
            ("Shown first".to_string(), Some(ArtifactType::Layout)),
            ("clip tail".to_string(), Some(ArtifactType::UnpaintedLayout)),
        ]
    );
}

/// Outside a layout tag a render mode change does not end a run, under no tag or under another one.
#[test]
fn a_render_mode_change_outside_a_layout_tag_keeps_the_run() {
    let shown = "q BT /F1 11 Tf 72 700 Td 0 Tr (Mar) Tj 3 Tr (gin) Tj ET Q\n";

    assert_eq!(spans_of(shown), [("Margin".to_string(), None)]);
    // The painting read keeps or drops the run by the mode of its first glyph, so a cut run would lose its tail.
    let painting: Vec<String> = PdfDocument::from_bytes(pdf_of(shown))
        .expect("the fixture opens")
        .extract_painting_spans(0)
        .expect("page 0 reads")
        .into_iter()
        .map(|span| span.text)
        .collect();
    assert_eq!(painting, ["Margin"]);
    assert_eq!(
        spans_of(&format!("/Artifact << /Type /Page >> BDC\n{shown}EMC\n")),
        [("Margin".to_string(), Some(ArtifactType::Page))]
    );
}

/// Two copies of one word at one spot, one painted and one not, in both orders.
#[test]
fn an_unpainted_copy_does_not_stand_for_the_shown_copy() {
    for (first, second) in [(3, 0), (0, 3)] {
        let copy = |mode: u8| format!("q BT /F1 11 Tf 72 700 Td {mode} Tr (Marigold) Tj ET Q\n");
        let spans = spans_of(&format!(
            "/Artifact << /Type /Layout >> BDC\n{}{}EMC\n",
            copy(first),
            copy(second)
        ));

        assert!(
            spans.contains(&("Marigold".to_string(), Some(ArtifactType::Layout))),
            "modes {first} then {second}: {spans:?}"
        );
    }
}

/// One line of two text objects, the first under `first` and the second under `second`.
fn two_runs(first: Option<&str>, second: Option<&str>) -> Vec<(String, Option<ArtifactType>)> {
    let run = |tag: Option<&str>, x: u32, text: &str| {
        let show = format!("q BT /F1 11 Tf {x} 700 Td ({text}) Tj ET Q\n");
        tag.map_or_else(|| show.clone(), |tag| format!("/Artifact << {tag} >> BDC\n{show}EMC\n"))
    };
    // "Alpha " is 32.4 points wide in 11 point Helvetica.
    spans_of(&format!("{}{}", run(first, 72, "Alpha "), run(second, 105, "omega")))
}

#[test]
fn a_layout_run_does_not_join_the_text_of_another_artifact() {
    let layout = "/Type /Layout";
    for (other, tag) in [
        ("/Type /Page", ArtifactType::Page),
        ("/Type /Background", ArtifactType::Background),
    ] {
        assert_eq!(
            two_runs(Some(layout), Some(other)),
            [
                ("Alpha".to_string(), Some(ArtifactType::Layout)),
                ("omega".to_string(), Some(tag.clone()))
            ]
        );
        assert_eq!(
            two_runs(Some(other), Some(layout)),
            [
                ("Alpha".to_string(), Some(tag)),
                ("omega".to_string(), Some(ArtifactType::Layout))
            ]
        );
    }
}

/// Layout text is printed like untagged text, so a word that the tag cuts in two stays whole.
#[test]
fn a_layout_run_joins_the_untagged_text_of_its_line() {
    let layout = "/Type /Layout";

    assert_eq!(
        two_runs(Some(layout), None),
        [("Alpha omega".to_string(), Some(ArtifactType::Layout))]
    );
    assert_eq!(two_runs(None, Some(layout)), [("Alpha omega".to_string(), None)]);
}

/// A real background artifact inside a word is joined to it, as before the layout tag was read.
#[test]
fn a_background_run_inside_a_word_leaves_the_word_whole() {
    let content = "q BT /F1 11 Tf 72 700 Td (Marma) Tj /Artifact << /Type /Background >> BDC (lade) Tj EMC \
                   ( jar) Tj ET Q\n";

    assert_eq!(spans_of(content), [("Marmalade jar".to_string(), None)]);
}

#[test]
fn a_layout_run_nested_in_another_artifact_takes_its_type() {
    for (outer, tag) in [
        ("/Type /Page", ArtifactType::Page),
        (
            "/Type /Pagination /Subtype /Header",
            ArtifactType::Pagination(PaginationSubtype::Header),
        ),
        (
            "/Type /Pagination /Subtype /Watermark",
            ArtifactType::Pagination(PaginationSubtype::Watermark),
        ),
    ] {
        let content = format!(
            "/Artifact << {outer} >> BDC\n/Artifact << /Type /Layout >> BDC\n\
             q BT /F1 11 Tf 72 700 Td (Nested) Tj ET Q\nEMC\nEMC\n"
        );

        assert_eq!(spans_of(&content), [("Nested".to_string(), Some(tag))]);
    }
}

/// An unpainted copy drawn between two shown runs of one word does not split the word.
#[test]
fn an_unpainted_run_does_not_split_a_shown_word() {
    let run = |x: f32, mode: u8, text: &str| format!("q BT /F1 11 Tf {x} 700 Td {mode} Tr ({text}) Tj ET Q\n");
    // "Mari" is 21.38 points wide in 11 point Helvetica.
    let content = format!(
        "{}/Artifact << /Type /Layout >> BDC\n{}EMC\n{}",
        run(72.0, 0, "Mari"),
        run(72.0, 3, "Veil"),
        run(93.38, 0, "gold")
    );

    let spans = spans_of(&content);

    assert!(spans.contains(&("Marigold".to_string(), None)), "{spans:?}");
}

/// Some producers draw the space between two words as invisible text. It still separates them.
#[test]
fn an_unpainted_space_separates_the_words_beside_it() {
    // Word spacing narrows the space to 1.06 points, too little to separate the words by their geometry.
    let content = "/Artifact << /Type /Layout >> BDC\nq BT /F1 11 Tf 72 700 Td -2 Tw (Mari) Tj 3 Tr ( ) Tj 0 Tr (gold) Tj \
                   ET Q\nEMC\n";

    assert_eq!(
        spans_of(content),
        [("Mari gold".to_string(), Some(ArtifactType::Layout))]
    );
}

#[test]
fn the_span_read_and_the_character_read_hold_the_same_text() {
    let document = PdfDocument::from_bytes(pdf()).expect("the fixture opens");
    let letters = |text: String| {
        let mut letters: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
        letters.sort_unstable();
        letters
    };
    let spans: String = document
        .extract_spans(0)
        .expect("page 0 reads")
        .iter()
        .map(|span| span.text.as_str())
        .collect();
    let chars: String = document
        .extract_chars(0)
        .expect("page 0 reads")
        .iter()
        .map(|c| c.char)
        .collect();
    assert_eq!(letters(spans), letters(chars));
}
