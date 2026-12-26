//! Widget form-field values appended to a page's text.

use std::collections::HashMap;

use aho_corasick::{AhoCorasick, AhoCorasickKind};

use crate::pdf::text::stands_alone;

/// The widget values of one page that are considered for its text.
pub(super) const MAX_WIDGETS_PER_PAGE: usize = 10_000;

#[cfg(test)]
thread_local! {
    /// Bytes of text searched for field values on this thread, for the operation-count test.
    static SEARCHED_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One automaton over `values`. The kind is fixed because the automatic choice builds a dense
/// transition table for a few patterns however long they are, and field values have no length
/// limit; this one grows linearly with their bytes.
fn value_automaton(values: &[&str]) -> Option<AhoCorasick> {
    AhoCorasick::builder()
        .kind(Some(AhoCorasickKind::ContiguousNFA))
        .build(values)
        .ok()
}

/// Append Widget form-field values that are absent from `text`.
///
/// Handles interactive (non-flattened) PDFs where field values live only in Widget `/V`
/// entries and are absent from the page content stream. Values already present in `text`
/// (e.g. flattened PDFs where the appearance stream was rendered into the content stream)
/// are skipped to prevent duplication.
///
/// A field is skipped when `value` stands as a token of its own ([`stands_alone`]) in the page
/// text or in a value appended before it, so a flattened PDF does not repeat its values while a
/// short value is not taken for a piece of a longer word. A value that the page prints for another
/// reason (e.g. "Smith" in "John Smith") is still skipped.
///
/// Values are appended after all content-stream text, not interleaved at their bounding-box
/// positions. This is the intended ordering for the initial implementation: interactive
/// PDFs rarely have dense label+value proximity requirements, and span-level interleaving
/// would require re-sorting the column-aware span list which is not guaranteed to be
/// monotonically ordered by Y.
///
/// Appends in top-to-bottom page order (descending by annotation mid-Y). Only the first
/// [`MAX_WIDGETS_PER_PAGE`] values are considered; returns how many were past that.
pub(super) fn append_missing_widget_values(text: &mut String, widgets: &[(f64, String)]) -> usize {
    let unread = widgets.len().saturating_sub(MAX_WIDGETS_PER_PAGE);
    if unread > 0 {
        tracing::warn!(
            widgets = widgets.len(),
            limit = MAX_WIDGETS_PER_PAGE,
            "page has more form fields than are read into its text"
        );
    }
    let widgets = &widgets[..widgets.len().min(MAX_WIDGETS_PER_PAGE)];
    if widgets.is_empty() {
        return unread;
    }
    let mut ids: HashMap<&str, usize> = HashMap::new();
    let mut values: Vec<&str> = Vec::new();
    for (_, value) in widgets {
        ids.entry(value.as_str()).or_insert_with(|| {
            values.push(value.as_str());
            values.len() - 1
        });
    }
    // One automaton over every value, so the page text and each appended value are read once
    // instead of the whole text once per field.
    let automaton = value_automaton(&values);
    let mut present = vec![false; values.len()];
    let mark = |haystack: &str, present: &mut [bool]| {
        #[cfg(test)]
        SEARCHED_BYTES.with(|searched| searched.set(searched.get() + haystack.len()));
        if let Some(automaton) = &automaton {
            for found in automaton.find_overlapping_iter(haystack) {
                if stands_alone(haystack, found.start(), found.end()) {
                    present[found.pattern().as_usize()] = true;
                }
            }
        }
    };
    mark(text, &mut present);
    for (_, value) in widgets {
        let id = ids[value.as_str()];
        let found = present[id]
            || (automaton.is_none()
                && text
                    .match_indices(value.as_str())
                    .any(|(at, matched)| stands_alone(text, at, at + matched.len())));
        if !found {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(value);
            mark(value, &mut present);
            present[id] = true;
        }
    }
    unread
}

#[cfg(test)]
mod tests {
    use super::*;

    fn widgets(values: &[&str]) -> Vec<(f64, String)> {
        values.iter().map(|value| (0.0, (*value).to_owned())).collect()
    }

    #[test]
    fn values_already_in_the_text_or_in_an_earlier_value_are_skipped() {
        let mut text = "Name: John Smith".to_owned();

        append_missing_widget_values(
            &mut text,
            &widgets(&["Smith", "Oak Street 12", "Oak", "Street 1", "Oak Street 12", "Berlin"]),
        );

        assert_eq!(text, "Name: John Smith\nOak Street 12\nStreet 1\nBerlin");
    }

    #[test]
    fn a_value_inside_a_longer_word_or_number_is_appended() {
        let mut text = "Tax year 2024, filed Yesterday".to_owned();

        append_missing_widget_values(&mut text, &widgets(&["2", "Yes", "2024"]));

        assert_eq!(text, "Tax year 2024, filed Yesterday\n2\nYes");
    }

    #[test]
    fn a_few_long_values_are_searched_with_a_compact_automaton() {
        let long = ["a".repeat(10_000), "b".repeat(10_000), "c".repeat(10_000)];
        let values: Vec<&str> = long.iter().map(String::as_str).collect();

        let automaton = value_automaton(&values).expect("the automaton builds");

        assert_eq!(automaton.kind(), AhoCorasickKind::ContiguousNFA);
    }

    #[test]
    fn many_fields_are_capped_and_search_each_byte_once() {
        let many: Vec<(f64, String)> = (0..50_000).map(|field| (0.0, format!("<{field}>"))).collect();
        let mut text = "body".to_owned();
        SEARCHED_BYTES.with(|searched| searched.set(0));

        let unread = append_missing_widget_values(&mut text, &many);

        assert_eq!(unread, 40_000);

        let expected: String = (0..MAX_WIDGETS_PER_PAGE).map(|field| format!("\n<{field}>")).collect();
        assert_eq!(text, format!("body{expected}"));
        // The page text and each appended value, without the newlines between them.
        assert_eq!(
            SEARCHED_BYTES.with(std::cell::Cell::get),
            text.len() - MAX_WIDGETS_PER_PAGE
        );
    }
}
