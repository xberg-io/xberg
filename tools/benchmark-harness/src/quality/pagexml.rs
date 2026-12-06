//! Line-level scoring of handwriting recognition against PAGE XML ground truth, so a recognizer
//! can be scored on gold line polygons without running segmentation.
//!
//! # Extraction rules (frozen)
//!
//! These rules define the gold line set. Changing them changes every recorded baseline, so they
//! must not change after the first baseline is taken.
//!
//! 1. A line is a `TextLine` element, in document order, wherever it sits in the region tree.
//!    Gold lines follow document order, not the page's `ReadingOrder` element.
//! 2. Its gold text is the `Unicode` child of its own direct `TextEquiv` child with the lowest
//!    `index` attribute (absent or unparsable counts as 0, negatives sort lowest; the first of equal
//!    indexes wins).
//!    `Word`-level `TextEquiv` elements are never used, even when the line has none.
//! 3. The text is NFC-normalized, every whitespace run (any `char::is_whitespace`) becomes one
//!    space, and leading and trailing whitespace is removed. Case, punctuation and bidi control
//!    characters are kept as written.
//! 4. A line whose normalized text is empty, or that has no direct `TextEquiv`, is skipped before
//!    its `Coords` are looked at.
//! 5. The polygon is the line's own `Coords@points`: `x,y` pairs separated by whitespace, with
//!    integer or decimal coordinates (decimals are truncated toward zero) and a trailing `,` or `;`
//!    after a pair tolerated. A remaining line (rule 4) without a valid `Coords` is an error, not
//!    a skip, because it cannot be cropped later.
//! 6. Element names are matched by local name, so the PAGE namespace version does not matter.
//!
//! # Scoring
//!
//! Hypotheses are normalized by rule 3 and paired with gold lines by position. Per-line CER is
//! the character edit distance over the gold line's character count; the page-level figures are
//! the median of the per-line CERs (mean of the two middle values for an even count) and the
//! micro CER (summed distance over summed gold characters). Unlike
//! [`char_error_rate`](super::char_error_rate) there is no length cap: lines are short.

use roxmltree::{Document, Node, ParsingOptions};
use thiserror::Error;

use super::edit_distance;

/// Upper bound on XML nodes parsed from one document.
const MAX_XML_NODES: u32 = 1_000_000;

/// Failure to read PAGE XML or to pair hypotheses with its lines.
#[derive(Debug, Error)]
pub enum PageXmlError {
    /// The document is not well-formed XML.
    #[error("invalid PAGE XML: {0}")]
    Xml(#[from] roxmltree::Error),
    /// A line with gold text has no usable polygon.
    #[error("line {line_id}: missing or invalid Coords@points `{points}`")]
    InvalidCoords {
        /// The `TextLine@id`.
        line_id: String,
        /// The offending `points` attribute, empty when absent.
        points: String,
    },
    /// Hypotheses and gold lines cannot be paired by position.
    #[error("{gold} gold lines but {hypotheses} hypotheses")]
    LineCountMismatch {
        /// Gold line count.
        gold: usize,
        /// Hypothesis count.
        hypotheses: usize,
    },
    /// There is nothing to score.
    #[error("no gold lines to score")]
    NoLines,
}

/// One gold line: its polygon and normalized text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageXmlLine {
    /// The `TextLine@id`, empty when absent.
    pub id: String,
    /// Polygon vertices in page pixels, in document order.
    pub polygon: Vec<(i32, i32)>,
    /// Gold text after [`normalize_line_text`].
    pub text: String,
}

/// CER of one line.
#[derive(Debug, Clone, PartialEq)]
pub struct LineScore {
    /// The gold line's id.
    pub id: String,
    /// Character edit distance between hypothesis and gold.
    pub edit_distance: usize,
    /// Gold line length in characters.
    pub reference_chars: usize,
    /// `edit_distance / reference_chars`.
    pub cer: f64,
}

/// Line scores plus the page-level summaries.
#[derive(Debug, Clone, PartialEq)]
pub struct LineScoreReport {
    /// One score per gold line, in order.
    pub lines: Vec<LineScore>,
    /// Median of the per-line CERs.
    pub median_cer: f64,
    /// Summed edit distance over summed gold characters.
    pub micro_cer: f64,
}

/// NFC-normalize, collapse whitespace runs to a single space and trim (rule 3).
pub fn normalize_line_text(text: &str) -> String {
    super::normalize_for_error_rate(text)
}

/// Extract the gold lines of a PAGE XML document by the module's rules.
pub fn parse_page_xml_lines(xml: &str) -> Result<Vec<PageXmlLine>, PageXmlError> {
    let options = ParsingOptions {
        nodes_limit: MAX_XML_NODES,
        ..ParsingOptions::default()
    };
    let doc = Document::parse_with_options(xml, options)?;
    let mut lines = Vec::new();
    for line in doc.descendants().filter(|n| n.has_tag_name("TextLine")) {
        let Some(unicode) = line
            .children()
            .filter(|n| n.has_tag_name("TextEquiv"))
            .min_by_key(text_equiv_index)
            .and_then(|equiv| equiv.children().find(|n| n.has_tag_name("Unicode")))
        else {
            continue;
        };
        let raw: String = unicode
            .descendants()
            .filter(|n| n.is_text())
            .filter_map(|n| n.text())
            .collect();
        let text = normalize_line_text(&raw);
        if text.is_empty() {
            continue;
        }
        let id = line.attribute("id").unwrap_or("").to_string();
        let points = line
            .children()
            .find(|n| n.has_tag_name("Coords"))
            .and_then(|coords| coords.attribute("points"))
            .unwrap_or("");
        let polygon = parse_points(points).ok_or_else(|| PageXmlError::InvalidCoords {
            line_id: id.clone(),
            points: points.to_string(),
        })?;
        lines.push(PageXmlLine { id, polygon, text });
    }
    Ok(lines)
}

fn text_equiv_index(equiv: &Node) -> i32 {
    equiv.attribute("index").and_then(|i| i.parse().ok()).unwrap_or(0)
}

fn parse_points(points: &str) -> Option<Vec<(i32, i32)>> {
    let polygon = points
        .split_whitespace()
        .map(|pair| pair.trim_end_matches([',', ';']))
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (x, y) = pair.split_once(',')?;
            Some((parse_coordinate(x)?, parse_coordinate(y)?))
        })
        .collect::<Option<Vec<_>>>()?;
    (!polygon.is_empty()).then_some(polygon)
}

fn parse_coordinate(value: &str) -> Option<i32> {
    let parsed: f64 = value.parse().ok()?;
    parsed.is_finite().then_some(parsed as i32)
}

/// Score `hypotheses` (one per gold line, in order) against `gold`.
pub fn score_lines(gold: &[PageXmlLine], hypotheses: &[&str]) -> Result<LineScoreReport, PageXmlError> {
    if gold.len() != hypotheses.len() {
        return Err(PageXmlError::LineCountMismatch {
            gold: gold.len(),
            hypotheses: hypotheses.len(),
        });
    }
    if gold.is_empty() {
        return Err(PageXmlError::NoLines);
    }
    let lines: Vec<LineScore> = gold
        .iter()
        .zip(hypotheses)
        .map(|(line, hypothesis)| {
            let reference: Vec<char> = line.text.chars().collect();
            let hypothesis: Vec<char> = normalize_line_text(hypothesis).chars().collect();
            let distance = edit_distance(&reference, &hypothesis);
            LineScore {
                id: line.id.clone(),
                edit_distance: distance,
                reference_chars: reference.len(),
                cer: distance as f64 / reference.len() as f64,
            }
        })
        .collect();
    let total_distance: usize = lines.iter().map(|l| l.edit_distance).sum();
    let total_chars: usize = lines.iter().map(|l| l.reference_chars).sum();
    let mut sorted: Vec<f64> = lines.iter().map(|l| l.cer).collect();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    let median_cer = if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    };
    Ok(LineScoreReport {
        lines,
        median_cer,
        micro_cer: total_distance as f64 / total_chars as f64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<PcGts xmlns="http://schema.primaresearch.org/PAGE/gts/pagecontent/2018-07-15">
  <Page imageFilename="p.jpg" imageWidth="100" imageHeight="100">
    <TextRegion id="stub">
      <Coords points="0,0 1,0 1,1 0,1"/>
      <TextLine id="stub_line">
        <Coords points="0,0 1,0 1,1 0,1"/>
        <Word id="w0"><Coords points="0,0 1,0"/><TextEquiv><Unicode>word only</Unicode></TextEquiv></Word>
      </TextLine>
    </TextRegion>
    <TextRegion id="r0">
      <Coords points="0,0 100,0 100,50 0,50"/>
      <TextLine id="l0">
        <Coords points="10,20 90,20 90,30 10,30"/>
        <Word id="w1"><Coords points="10,20 20,30"/><TextEquiv><Unicode>ignored</Unicode></TextEquiv></Word>
        <TextEquiv><Unicode>  the   cat
  sat </Unicode></TextEquiv>
      </TextLine>
      <TextLine id="l1">
        <Coords points="10,40 90,40 90,48 10,48"/>
        <TextEquiv><Unicode>   </Unicode></TextEquiv>
      </TextLine>
      <TextLine id="l2">
        <Coords points="10,60 90,60"/>
        <TextEquiv><Unicode>e&#769;t&#233;</Unicode></TextEquiv>
      </TextLine>
    </TextRegion>
  </Page>
</PcGts>"#;

    fn line(text: &str) -> PageXmlLine {
        PageXmlLine {
            id: String::new(),
            polygon: vec![(0, 0)],
            text: text.to_string(),
        }
    }

    #[test]
    fn extracts_line_level_text_and_skips_word_only_and_blank_lines() {
        let lines = parse_page_xml_lines(PAGE).unwrap();
        assert_eq!(
            lines,
            vec![
                PageXmlLine {
                    id: "l0".into(),
                    polygon: vec![(10, 20), (90, 20), (90, 30), (10, 30)],
                    text: "the cat sat".into(),
                },
                PageXmlLine {
                    id: "l2".into(),
                    polygon: vec![(10, 60), (90, 60)],
                    text: "\u{e9}t\u{e9}".into(),
                },
            ]
        );
    }

    #[test]
    fn rejects_line_with_malformed_coords() {
        let xml = r#"<PcGts><Page><TextRegion><TextLine id="bad"><Coords points="1,2 x,3"/>
            <TextEquiv><Unicode>a</Unicode></TextEquiv></TextLine></TextRegion></Page></PcGts>"#;
        match parse_page_xml_lines(xml) {
            Err(PageXmlError::InvalidCoords { line_id, points }) => {
                assert_eq!(line_id, "bad");
                assert_eq!(points, "1,2 x,3");
            }
            other => panic!("expected InvalidCoords, got {other:?}"),
        }
    }

    #[test]
    fn normalization_keeps_case_punctuation_and_bidi_marks() {
        assert_eq!(normalize_line_text("A,\u{200f} b\t\u{a0}C"), "A,\u{200f} b C");
    }

    #[test]
    fn scores_known_edit_distances() {
        let gold = vec![line("kitten"), line("abcd"), line("hello world")];
        let report = score_lines(&gold, &["sitting", "abcd", "hello  world"]).unwrap();
        let distances: Vec<usize> = report.lines.iter().map(|l| l.edit_distance).collect();
        assert_eq!(distances, vec![3, 0, 0]);
        assert_eq!(report.lines[0].cer, 0.5);
        assert_eq!(report.median_cer, 0.0);
        assert_eq!(report.micro_cer, 3.0 / 21.0);
    }

    #[test]
    fn median_of_even_count_averages_the_middle_pair() {
        let gold = vec![line("abcd"), line("abcd"), line("abcd"), line("abcd")];
        let report = score_lines(&gold, &["abcd", "abcx", "abxx", "xxxx"]).unwrap();
        assert_eq!(report.median_cer, (0.25 + 0.5) / 2.0);
        assert_eq!(report.micro_cer, 7.0 / 16.0);
    }

    #[test]
    fn mismatched_or_empty_inputs_are_errors() {
        let gold = vec![line("a")];
        assert!(matches!(
            score_lines(&gold, &[]),
            Err(PageXmlError::LineCountMismatch { gold: 1, hypotheses: 0 })
        ));
        assert!(matches!(score_lines(&[], &[]), Err(PageXmlError::NoLines)));
    }

    fn single_line_doc(root_attrs: &str, body: &str) -> String {
        format!(
            r#"<PcGts{root_attrs}><Page><TextRegion><TextLine id="a"><Coords points="1,2 3,4"/>{body}</TextLine></TextRegion></Page></PcGts>"#
        )
    }

    #[test]
    fn namespace_version_does_not_change_the_extracted_lines() {
        let body = "<TextEquiv><Unicode>x y</Unicode></TextEquiv>";
        let expected = vec![PageXmlLine {
            id: "a".into(),
            polygon: vec![(1, 2), (3, 4)],
            text: "x y".into(),
        }];
        for attrs in [
            r#" xmlns="http://schema.primaresearch.org/PAGE/gts/pagecontent/2013-07-15""#,
            r#" xmlns="http://schema.primaresearch.org/PAGE/gts/pagecontent/2019-07-15""#,
            "",
        ] {
            assert_eq!(
                parse_page_xml_lines(&single_line_doc(attrs, body)).unwrap(),
                expected,
                "{attrs}"
            );
        }
    }

    #[test]
    fn walks_lines_in_nested_regions_in_document_order() {
        let xml = r#"<PcGts><Page>
            <TextRegion id="outer">
              <TextLine id="first"><Coords points="0,0"/><TextEquiv><Unicode>one</Unicode></TextEquiv></TextLine>
              <TextRegion id="inner">
                <TextLine id="second"><Coords points="0,1"/><TextEquiv><Unicode>two</Unicode></TextEquiv></TextLine>
              </TextRegion>
              <TextLine id="third"><Coords points="0,2"/><TextEquiv><Unicode>three</Unicode></TextEquiv></TextLine>
            </TextRegion></Page></PcGts>"#;
        let ids: Vec<String> = parse_page_xml_lines(xml).unwrap().into_iter().map(|l| l.id).collect();
        assert_eq!(ids, ["first", "second", "third"]);
    }

    #[test]
    fn float_coordinates_are_truncated_and_trailing_separators_tolerated() {
        let xml = r#"<PcGts><Page><TextRegion><TextLine id="f"><Coords points="10.9,20.2 30,40.5, "/>
            <TextEquiv><Unicode>a</Unicode></TextEquiv></TextLine></TextRegion></Page></PcGts>"#;
        let lines = parse_page_xml_lines(xml).unwrap();
        assert_eq!(lines[0].polygon, vec![(10, 20), (30, 40)]);
    }

    #[test]
    fn non_finite_coordinates_are_invalid() {
        let xml = r#"<PcGts><Page><TextRegion><TextLine id="n"><Coords points="NaN,1"/>
            <TextEquiv><Unicode>a</Unicode></TextEquiv></TextLine></TextRegion></Page></PcGts>"#;
        assert!(matches!(
            parse_page_xml_lines(xml),
            Err(PageXmlError::InvalidCoords { .. })
        ));
    }

    #[test]
    fn comment_inside_unicode_keeps_the_text_after_it() {
        let body = "<TextEquiv><Unicode>ab<!-- note -->cd</Unicode></TextEquiv>";
        let lines = parse_page_xml_lines(&single_line_doc("", body)).unwrap();
        assert_eq!(lines[0].text, "abcd");
    }

    #[test]
    fn negative_index_is_lower_than_an_unindexed_text_equiv() {
        let body = r#"<TextEquiv><Unicode>none</Unicode></TextEquiv>
            <TextEquiv index="-1"><Unicode>low</Unicode></TextEquiv>"#;
        let lines = parse_page_xml_lines(&single_line_doc("", body)).unwrap();
        assert_eq!(lines[0].text, "low");
    }

    #[test]
    fn lowest_index_text_equiv_is_the_gold_text() {
        let body = r#"<TextEquiv index="2"><Unicode>third</Unicode></TextEquiv>
            <TextEquiv index="1"><Unicode>second</Unicode></TextEquiv>
            <TextEquiv><Unicode>default zero</Unicode></TextEquiv>"#;
        let lines = parse_page_xml_lines(&single_line_doc("", body)).unwrap();
        assert_eq!(lines[0].text, "default zero");
        let body = r#"<TextEquiv index="5"><Unicode>five</Unicode></TextEquiv>
            <TextEquiv index="3"><Unicode>three</Unicode></TextEquiv>"#;
        let lines = parse_page_xml_lines(&single_line_doc("", body)).unwrap();
        assert_eq!(lines[0].text, "three");
    }

    #[test]
    fn hypothesis_normalising_to_nothing_scores_a_full_error() {
        let report = score_lines(&[line("abc")], &[" \t\n"]).unwrap();
        assert_eq!(report.lines[0].edit_distance, 3);
        assert_eq!(report.lines[0].cer, 1.0);
        assert_eq!(report.median_cer, 1.0);
        assert_eq!(report.micro_cer, 1.0);
    }

    #[test]
    fn document_with_only_blank_lines_has_nothing_to_score() {
        let body = "<TextEquiv><Unicode>  </Unicode></TextEquiv>";
        let gold = parse_page_xml_lines(&single_line_doc("", body)).unwrap();
        assert!(gold.is_empty());
        assert!(matches!(score_lines(&gold, &[]), Err(PageXmlError::NoLines)));
    }
}
