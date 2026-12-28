//! Citation fusion: enrich LLM output with extracted OCR/metadata context.
//!
//! Takes the merged vision-LLM JSON and optionally fuses each value with
//! extracted source data (page numbers, bounding boxes, confidence scores).
//! Produces a cited envelope beside the merged values as they were.
//!
//! A string or number is located by its words. Text is split on whitespace and
//! compared case-insensitively without surrounding sentence punctuation, brackets
//! or quotes; each Han, Hiragana, Katakana and Thai character is a word of its own,
//! and numbers compare without thousands-group commas or trailing fraction zeros.
//! An element scores the longest run of the value's words that it holds
//! contiguously, as a share of all the value's words. The highest score wins, then
//! the shortest element, then the first. `null` and booleans are never matched.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Upper bound on word comparisons in one [`fuse`] call.
const MATCH_BUDGET: usize = 100_000_000;

/// Punctuation that is not part of a word when it starts or ends one. Signs, `%`
/// and currency symbols are kept because they change what a value says.
const WORD_PUNCTUATION: &[char] = &[
    '.', ',', ';', ':', '!', '?', '(', ')', '[', ']', '{', '}', '"', '\'', '\u{201c}', '\u{201d}', '\u{2018}',
    '\u{2019}', '\u{ab}', '\u{bb}', '\u{3001}', '\u{3002}', '\u{300c}', '\u{300d}', '\u{ff08}', '\u{ff09}', '\u{ff0c}',
    '\u{ff1a}',
];

/// Provenance of a cited field value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CitationSource {
    /// A model value that no source element holds.
    Llm,
    /// Value fused from both LLM output and extracted source data.
    Fused,
    /// A blank (`null`) value, which has no provenance.
    None,
}

/// A single field with its citation envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CitedField {
    /// The field value.
    pub value: serde_json::Value,
    /// 1-based page number where the value appears, when known.
    pub page: Option<u32>,
    /// Bounding box `[x1, y1, x2, y2]`, when known.
    pub bbox: Option<[f64; 4]>,
    /// Confidence in the citation, when known.
    pub confidence: Option<f64>,
    /// Provenance of the value.
    pub source: CitationSource,
}

/// Both views of the fused output: citation-wrapped and plain.
pub struct CitationOutput {
    /// Citation-wrapped envelope (or the original `merged` when citations are off).
    pub structured_output: serde_json::Value,
    /// The merged values without citation envelopes: the `merged` input, unchanged.
    pub structured_output_flat: serde_json::Value,
}

/// Fuse merged vision-LLM output with extracted OCR elements.
///
/// # Arguments
/// * `merged` - Merged JSON output from the schema module
/// * `ocr_elements` - Extracted OCR elements (as `serde_json::Value`): each is read for
///   `text`, `page_number` and a box, either `bbox` as `[x1, y1, x2, y2]` or the
///   `geometry` of a serialized `OcrElement`
/// * `emit_citations` - Whether to produce citation envelopes
/// * `match_threshold` - Minimum share (`0.0`-`1.0`, inclusive) of a value's words that
///   an element must hold contiguously to be accepted as its source
/// * `fused_confidence` - Confidence recorded on a successfully fused field
///
/// # Returns
/// - `structured_output`: Citation-wrapped envelope if `emit_citations=true`, else original `merged`
/// - `structured_output_flat`: `merged`, unchanged, whatever keys its objects have
///
/// # Implementation notes
/// `ocr_elements` is taken as `&[serde_json::Value]` because the concrete type is opaque
/// to this module. `match_threshold` and `fused_confidence` are caller parameters: the
/// mechanism imposes no default, matching the rest of this module. Matching does a
/// bounded amount of work per call; values reached after the bound are reported as
/// [`CitationSource::Llm`] and a warning is logged.
pub fn fuse(
    merged: serde_json::Value,
    ocr_elements: &[serde_json::Value],
    emit_citations: bool,
    match_threshold: f64,
    fused_confidence: f64,
) -> CitationOutput {
    if !emit_citations {
        return CitationOutput {
            structured_output: merged.clone(),
            structured_output_flat: merged,
        };
    }

    let mut matcher = Matcher::new(ocr_elements, match_threshold, fused_confidence, MATCH_BUDGET);
    let structured_output = matcher.envelope(&merged);

    CitationOutput {
        structured_output,
        structured_output_flat: merged,
    }
}

/// One source element, split into words once for all values.
struct Element {
    words: Vec<u32>,
    chars: usize,
    page: Option<u32>,
    bbox: Option<[f64; 4]>,
}

struct Matcher {
    /// Every word of every element, numbered so that words compare as integers.
    vocabulary: HashMap<String, u32>,
    elements: Vec<Element>,
    threshold: f64,
    confidence: f64,
    budget: usize,
    exhausted: bool,
}

impl Matcher {
    fn new(ocr_elements: &[serde_json::Value], threshold: f64, confidence: f64, budget: usize) -> Self {
        let mut vocabulary = HashMap::new();
        let elements = ocr_elements
            .iter()
            .filter_map(|ocr| {
                let text = ocr.get("text")?.as_str()?;
                let mut chars = 0;
                let words = split_words(text)
                    .into_iter()
                    .map(|word| {
                        chars += word.chars().count();
                        let next = u32::try_from(vocabulary.len()).unwrap_or(u32::MAX);
                        *vocabulary.entry(word).or_insert(next)
                    })
                    .collect();
                Some(Element {
                    words,
                    chars,
                    page: ocr
                        .get("page_number")
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|page| u32::try_from(page).ok()),
                    bbox: extract_bbox(ocr),
                })
            })
            .collect();
        Self {
            vocabulary,
            elements,
            threshold,
            confidence,
            budget,
            exhausted: false,
        }
    }

    /// Walk the merged JSON and wrap leaf values in [`CitedField`] envelopes.
    fn envelope(&mut self, value: &serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Object(obj) => {
                serde_json::Value::Object(obj.iter().map(|(k, v)| (k.clone(), self.envelope(v))).collect())
            }
            serde_json::Value::Array(arr) => serde_json::Value::Array(arr.iter().map(|v| self.envelope(v)).collect()),
            leaf => {
                let cited = self.cite(leaf);
                serde_json::to_value(&cited).unwrap_or_else(|_| leaf.clone())
            }
        }
    }

    /// Cite one scalar value.
    fn cite(&mut self, value: &serde_json::Value) -> CitedField {
        let found = match value {
            serde_json::Value::String(text) => self.best_element(text),
            serde_json::Value::Number(number) => self.best_element(&number.to_string()),
            _ => None,
        };
        match found {
            Some((page, bbox)) => CitedField {
                value: value.clone(),
                page,
                bbox,
                confidence: Some(self.confidence),
                source: CitationSource::Fused,
            },
            None => CitedField {
                value: value.clone(),
                page: None,
                bbox: None,
                confidence: None,
                source: if value.is_null() {
                    CitationSource::None
                } else {
                    CitationSource::Llm
                },
            },
        }
    }

    /// Page and box of the element that best holds `text`.
    fn best_element(&mut self, text: &str) -> Option<(Option<u32>, Option<[f64; 4]>)> {
        if self.exhausted {
            return None;
        }
        let words: Vec<u32> = split_words(text)
            .iter()
            .map(|word| self.vocabulary.get(word).copied().unwrap_or(u32::MAX))
            .collect();
        if words.iter().all(|&word| word == u32::MAX) {
            return None;
        }

        let mut best: Option<(usize, &Element)> = None;
        for element in &self.elements {
            let cost = words.len().saturating_mul(element.words.len().max(1));
            let Some(left) = self.budget.checked_sub(cost) else {
                self.exhausted = true;
                tracing::warn!("citation matching reached its work limit; the remaining values are not cited");
                return None;
            };
            self.budget = left;

            let run = longest_run(&words, &element.words);
            if run == 0 || (run as f64 / words.len() as f64) < self.threshold {
                continue;
            }
            if best.is_none_or(|(best_run, held)| run > best_run || (run == best_run && element.chars < held.chars)) {
                best = Some((run, element));
            }
        }
        best.map(|(_, element)| (element.page, element.bbox))
    }
}

/// Length of the longest run of `value` words that `element` holds contiguously.
fn longest_run(value: &[u32], element: &[u32]) -> usize {
    let mut runs = vec![0_usize; value.len() + 1];
    let mut longest = 0;
    for &word in element {
        for index in (0..value.len()).rev() {
            runs[index + 1] = if value[index] == word { runs[index] + 1 } else { 0 };
            longest = longest.max(runs[index + 1]);
        }
    }
    longest
}

/// Split text into the words that citation matching compares.
fn split_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    for chunk in text.split_whitespace() {
        let mut start = 0;
        for (index, ch) in chunk.char_indices() {
            if is_unspaced_script(ch) {
                push_word(&mut words, &chunk[start..index]);
                start = index + ch.len_utf8();
                push_word(&mut words, &chunk[index..start]);
            }
        }
        push_word(&mut words, &chunk[start..]);
    }
    words
}

fn push_word(words: &mut Vec<String>, raw: &str) {
    let mut word = raw.trim_end_matches(WORD_PUNCTUATION);
    loop {
        word = word.trim_start_matches(|c: char| c != '.' && WORD_PUNCTUATION.contains(&c));
        match word.strip_prefix('.') {
            Some(rest) if !rest.starts_with(|c: char| c.is_ascii_digit()) => word = rest,
            _ => break,
        }
    }
    if !word.is_empty() {
        words.push(canonical_number(word).unwrap_or_else(|| word.to_lowercase()));
    }
}

/// Han, Hiragana, Katakana and Thai are written without spaces between words.
fn is_unspaced_script(ch: char) -> bool {
    matches!(
        ch,
        '\u{0e00}'..='\u{0e7f}'
            | '\u{3040}'..='\u{30ff}'
            | '\u{31f0}'..='\u{31ff}'
            | '\u{3400}'..='\u{4dbf}'
            | '\u{4e00}'..='\u{9fff}'
            | '\u{f900}'..='\u{faff}'
            | '\u{ff66}'..='\u{ff9f}'
            | '\u{20000}'..='\u{3ffff}'
    )
}

/// The word without thousands-group commas and trailing fraction zeros, or `None`
/// when it is not a plain number.
fn canonical_number(word: &str) -> Option<String> {
    let unsigned = word.strip_prefix(['+', '-']).unwrap_or(word);
    let sign = &word[..word.len() - unsigned.len()];
    let (integer, fraction) = match unsigned.split_once('.') {
        Some((integer, fraction)) => (integer, Some(fraction)),
        None => (unsigned, None),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());

    let mut groups = integer.split(',');
    let first = groups.next().filter(|group| digits(group))?;
    let grouped = integer.contains(',');
    if grouped && (first.len() > 3 || !groups.all(|group| group.len() == 3 && digits(group))) {
        return None;
    }
    if fraction.is_some_and(|fraction| !digits(fraction)) {
        return None;
    }

    let mut number = format!("{sign}{}", integer.replace(',', ""));
    let fraction = fraction.map_or("", |fraction| fraction.trim_end_matches('0'));
    if !fraction.is_empty() {
        number.push('.');
        number.push_str(fraction);
    }
    Some(number)
}

/// The element's box as `[x1, y1, x2, y2]`, from its `bbox` or else its `geometry`.
fn extract_bbox(ocr: &serde_json::Value) -> Option<[f64; 4]> {
    let corners = match ocr.get("bbox") {
        Some(bbox) => {
            let bbox = bbox.as_array().filter(|coords| coords.len() == 4)?;
            [
                bbox[0].as_f64()?,
                bbox[1].as_f64()?,
                bbox[2].as_f64()?,
                bbox[3].as_f64()?,
            ]
        }
        None => geometry_corners(ocr.get("geometry")?)?,
    };
    let [x1, y1, x2, y2] = corners;
    (corners.iter().all(|coord| coord.is_finite()) && x2 >= x1 && y2 >= y1).then_some(corners)
}

/// The axis-aligned box around a rectangle or quadrilateral OCR geometry.
fn geometry_corners(geometry: &serde_json::Value) -> Option<[f64; 4]> {
    let number = |value: &serde_json::Value, key: &str| value.get(key).and_then(serde_json::Value::as_f64);
    let Some(points) = geometry.get("points") else {
        let left = number(geometry, "left")?;
        let top = number(geometry, "top")?;
        return Some([
            left,
            top,
            left + number(geometry, "width")?,
            top + number(geometry, "height")?,
        ]);
    };
    let mut corners: Option<[f64; 4]> = None;
    for point in points.as_array()? {
        let (x, y) = (number(point, "x")?, number(point, "y")?);
        let [x1, y1, x2, y2] = corners.unwrap_or([x, y, x, y]);
        corners = Some([x1.min(x), y1.min(y), x2.max(x), y2.max(y)]);
    }
    corners
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emit_citations_false_returns_passthrough() {
        let merged = serde_json::json!({"name": "Alice", "age": 30});
        let result = fuse(merged.clone(), &[], false, 0.8, 0.95);

        assert_eq!(result.structured_output, merged);
        assert_eq!(result.structured_output_flat, merged);
    }

    #[test]
    fn llm_envelope_passes_through() {
        let merged = serde_json::json!({
            "name": {
                "value": "Alice",
                "page": 1,
                "bbox": [10.0, 20.0, 100.0, 30.0],
                "source": "llm"
            }
        });

        let result = fuse(merged.clone(), &[], true, 0.8, 0.95);
        assert_eq!(result.structured_output_flat, merged);
    }

    fn cite(value: serde_json::Value, elements: &[serde_json::Value]) -> CitedField {
        let output = fuse(serde_json::json!({ "field": value }), elements, true, 0.8, 0.95);
        serde_json::from_value(output.structured_output["field"].clone()).expect("field is a CitedField")
    }

    fn element(text: &str, page: u32) -> serde_json::Value {
        serde_json::json!({ "text": text, "page_number": page })
    }

    #[test]
    fn a_value_without_a_match_is_attributed_to_the_model() {
        let field = cite(serde_json::json!("unknown_value"), &[]);

        assert_eq!(field.source, CitationSource::Llm);
        assert_eq!(field.value, serde_json::json!("unknown_value"));
        assert_eq!(field.page, None);
        assert_eq!(field.confidence, None);
    }

    #[test]
    fn a_value_inside_an_ocr_line_fuses() {
        let field = cite(serde_json::json!("Alice"), &[element("Name: Alice", 3)]);

        assert_eq!(field.source, CitationSource::Fused);
        assert_eq!(field.page, Some(3));
        assert_eq!(field.confidence, Some(0.95));
    }

    #[test]
    fn the_shortest_of_equally_scoring_elements_is_cited() {
        let elements = [element("Total 42.50 due on receipt", 1), element("Total 42.50", 2)];

        assert_eq!(cite(serde_json::json!("Total 42.50"), &elements).page, Some(2));
    }

    #[test]
    fn the_highest_scoring_element_is_cited_over_an_earlier_partial_one() {
        let elements = [
            element("one two three four", 1),
            element("one two three four five and more text", 2),
        ];

        assert_eq!(
            cite(serde_json::json!("one two three four five"), &elements).page,
            Some(2)
        );
    }

    #[test]
    fn a_run_at_the_threshold_fuses_and_one_below_it_does_not() {
        let value = serde_json::json!("one two three four five");

        assert_eq!(
            cite(value.clone(), &[element("one two three four", 1)]).source,
            CitationSource::Fused
        );
        assert_eq!(cite(value, &[element("one two three", 1)]).source, CitationSource::Llm);
    }

    #[test]
    fn null_and_booleans_are_never_matched() {
        let elements = [element("null true", 1)];

        assert_eq!(cite(serde_json::Value::Null, &elements).source, CitationSource::None);
        let flag = cite(serde_json::json!(true), &elements);
        assert_eq!(flag.source, CitationSource::Llm);
        assert_eq!(flag.page, None);
        assert_eq!(flag.bbox, None);
    }

    #[test]
    fn words_match_whole_or_not_at_all() {
        for (value, text) in [
            (serde_json::json!("Invoice"), "lnvoice"),
            (serde_json::json!("abc"), "abc-def"),
            (serde_json::json!(42), "USD 42.50"),
            (serde_json::json!(5), "-5"),
            (serde_json::json!(5), ".5"),
            (serde_json::json!(5), "(.5)"),
            (serde_json::json!(5), "\".5\""),
        ] {
            let field = cite(value.clone(), &[element(text, 1)]);
            assert_eq!(field.source, CitationSource::Llm, "{value} in {text}");
        }
    }

    #[test]
    fn numbers_match_across_grouping_and_trailing_zeros() {
        for (value, text) in [
            (serde_json::json!(42.5), "42.50"),
            (serde_json::json!(1200), "Total: 1,200.00."),
            (serde_json::json!(30.0), "(30)"),
        ] {
            let field = cite(value.clone(), &[element(text, 1)]);
            assert_eq!(field.source, CitationSource::Fused, "{value} in {text}");
        }
    }

    #[test]
    fn a_value_in_a_script_without_spaces_fuses() {
        let field = cite(
            serde_json::json!("\u{4e16}\u{754c}"),
            &[element("\u{4f60}\u{597d}\u{4e16}\u{754c}\u{3002}", 4)],
        );

        assert_eq!(field.source, CitationSource::Fused);
        assert_eq!(field.page, Some(4));
    }

    #[test]
    fn a_box_is_derived_from_ocr_geometry() {
        let rectangle = serde_json::json!({
            "text": "Alice",
            "geometry": {"type": "rectangle", "left": 10, "top": 20, "width": 30, "height": 5}
        });
        let quadrilateral = serde_json::json!({
            "text": "Bob",
            "geometry": {"type": "quadrilateral", "points": [
                {"x": 12, "y": 20}, {"x": 40, "y": 22}, {"x": 38, "y": 31}, {"x": 10, "y": 29}
            ]}
        });

        assert_eq!(
            cite(serde_json::json!("Alice"), std::slice::from_ref(&rectangle)).bbox,
            Some([10.0, 20.0, 40.0, 25.0])
        );
        assert_eq!(
            cite(serde_json::json!("Bob"), std::slice::from_ref(&quadrilateral)).bbox,
            Some([10.0, 20.0, 40.0, 31.0])
        );
    }

    #[test]
    fn a_box_with_reversed_corners_is_dropped() {
        let reversed = serde_json::json!({"text": "Alice", "bbox": [100.0, 20.0, 10.0, 30.0]});

        let field = cite(serde_json::json!("Alice"), &[reversed]);

        assert_eq!(field.source, CitationSource::Fused);
        assert_eq!(field.bbox, None);
    }

    #[test]
    fn values_past_the_work_limit_are_not_cited() {
        let elements = [element("Alice", 1)];
        let mut matcher = Matcher::new(&elements, 0.8, 0.95, 1);

        assert_eq!(matcher.cite(&serde_json::json!("Alice")).source, CitationSource::Fused);
        assert_eq!(matcher.cite(&serde_json::json!("Alice")).source, CitationSource::Llm);
    }

    #[test]
    fn an_object_with_a_value_key_keeps_every_member() {
        let merged = serde_json::json!({"weight": {"value": 10, "unit": "kg"}});

        let result = fuse(merged.clone(), &[], true, 0.8, 0.95);

        assert_eq!(result.structured_output_flat, merged);
        assert_eq!(result.structured_output["weight"]["unit"]["value"], "kg");
        assert_eq!(result.structured_output["weight"]["value"]["value"], 10);
    }

    #[test]
    fn scalar_with_matching_non_ascii_ocr_fuses() {
        let merged = serde_json::json!({"field": "世界"});
        let ocr = serde_json::json!({
            "text": "世界",
            "page_number": 2,
            "bbox": [11.0, 22.0, 110.0, 33.0]
        });

        let result = fuse(merged, &[ocr], true, 0.8, 0.95);
        let field = result.structured_output.get("field").unwrap();

        let cited: CitedField = serde_json::from_value(field.clone()).expect("field should deserialize as CitedField");
        assert_eq!(cited.source, CitationSource::Fused);
        assert_eq!(cited.page, Some(2));
        assert_eq!(cited.bbox, Some([11.0, 22.0, 110.0, 33.0]));
        assert_eq!(cited.confidence, Some(0.95));
    }

    #[test]
    fn nested_objects_are_handled_recursively() {
        let merged = serde_json::json!({
            "person": {
                "name": "Bob",
                "contact": {
                    "email": "bob@example.com"
                }
            }
        });

        let result = fuse(merged, &[], true, 0.8, 0.95);
        assert!(result.structured_output.get("person").is_some());
        assert!(
            result
                .structured_output
                .get("person")
                .and_then(|p| p.get("contact"))
                .is_some()
        );
    }
}
