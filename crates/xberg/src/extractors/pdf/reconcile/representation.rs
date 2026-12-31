//! Whether the element stream already carries a table or form value, and injection of those it
//! does not.

use super::super::normalized_pdf_tokens;
use super::super::policy::OCR_MERGE_POLICY;
use crate::pdf::text::stands_alone;
use crate::types::internal::{ElementKind, ElementSource, InternalDocument, InternalElement};
use std::collections::BTreeMap;

pub(in crate::extractors::pdf) fn attach_unrepresented_tables(
    doc: &mut InternalDocument,
    tables: Vec<crate::types::Table>,
) {
    if doc.tables.is_empty() {
        for table in tables {
            doc.push_table(table);
        }
    }
}

/// Puts each table of a page for which `doc` holds none at its place in the page order of the tables of `doc`.
/// The tables of `doc` are in page order already: the merge of the pages that were read adds them page by page.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(in crate::extractors::pdf) fn attach_tables_of_unread_pages(
    doc: &mut InternalDocument,
    mut tables: Vec<crate::types::Table>,
) {
    tables.retain(|table| doc.tables.iter().all(|held| held.page_number != table.page_number));
    for table in tables {
        let place = doc.tables.partition_point(|held| held.page_number <= table.page_number);
        doc.tables.insert(place, table);
        for element in &mut doc.elements {
            if let ElementKind::Table { table_index } = &mut element.kind
                && *table_index as usize >= place
            {
                *table_index += 1;
            }
        }
    }
}

/// Tokens of `texts`, as a consumable multiset.
pub(in crate::extractors::pdf) fn token_multiset<'a>(
    texts: impl IntoIterator<Item = &'a str>,
) -> ahash::AHashMap<String, usize> {
    let mut represented = ahash::AHashMap::<String, usize>::new();
    for text in texts {
        for token in normalized_pdf_tokens(text) {
            *represented.entry(token).or_default() += 1;
        }
    }
    represented
}

/// Element-stream tokens, bucketed by the page and source of the elements that carry them.
pub(in crate::extractors::pdf) type TokenBuckets =
    BTreeMap<(Option<u32>, Option<ElementSource>), ahash::AHashMap<String, usize>>;

/// Tokens the element stream already renders, as consumable multisets.
pub(in crate::extractors::pdf) fn element_token_buckets(doc: &InternalDocument) -> TokenBuckets {
    let mut buckets = TokenBuckets::new();
    for element in &doc.elements {
        let bucket = buckets.entry((element.page, element.source)).or_default();
        for token in normalized_pdf_tokens(&element.text) {
            *bucket.entry(token).or_default() += 1;
        }
    }
    buckets
}

/// Whether an element of `page` and `source` may carry the text of a table of `table_page` (0 when
/// unknown) read from `table_source`.
///
/// It must not sit on another page, and it must come from the table's own read or sit on the table's
/// page, where an OCR read of native ink holds the same words. An OCR or VLM element without a page
/// may hold the ink of any page.
fn may_back_table(
    page: Option<u32>,
    source: Option<ElementSource>,
    table_page: u32,
    table_source: ElementSource,
) -> bool {
    (page.is_none() || table_page == 0 || page == Some(table_page))
        && (source.is_none()
            || source == Some(table_source)
            || page == Some(table_page)
            || (page.is_none() && source != Some(ElementSource::Native)))
}

/// The buckets that may back a table, those on its own page first.
fn backing_buckets(
    buckets: &TokenBuckets,
    table_page: u32,
    table_source: ElementSource,
) -> Vec<(Option<u32>, Option<ElementSource>)> {
    let may_back =
        |&(page, source): &(Option<u32>, Option<ElementSource>)| may_back_table(page, source, table_page, table_source);
    if table_page == 0 {
        return buckets.keys().copied().filter(may_back).collect();
    }
    [Some(table_page), None]
        .into_iter()
        .flat_map(|page| buckets.range((page, None)..=(page, Some(ElementSource::Vlm))))
        .map(|(key, _)| *key)
        .filter(may_back)
        .collect()
}

/// Whether `table`'s cell text is already carried by the element stream.
///
/// Only elements that pass [`may_back_table`] count. Compares on `normalized_pdf_tokens`, so
/// whitespace, line wrapping and edge punctuation do not matter — a table reconstructed from prose
/// lines that are still in the stream verbatim reads as represented. Accounting is multiset based
/// like `structured_native_token_coverage`: each text occurrence backs at most one cell occurrence,
/// and the occurrences are consumed only when the table is judged represented, so one table cannot
/// mask the next.
///
/// Both bailouts err toward returning `false` (inject), because a duplicated
/// table costs precision while a dropped one costs content.
pub(in crate::extractors::pdf) fn table_is_represented(
    table: &crate::types::Table,
    source: ElementSource,
    buckets: &mut TokenBuckets,
) -> bool {
    let tokens = token_multiset(table.cells.iter().flatten().map(String::as_str));
    let total = tokens.values().sum::<usize>();
    if total < OCR_MERGE_POLICY.min_table_tokens_for_containment {
        return false;
    }
    let keys = backing_buckets(buckets, table.page_number, source);
    let matched = tokens
        .iter()
        .map(|(token, count)| {
            let available = keys
                .iter()
                .filter_map(|key| buckets.get(key)?.get(token))
                .sum::<usize>();
            (*count).min(available)
        })
        .sum::<usize>();
    if !meets_representation(matched, total) {
        return false;
    }
    for (token, mut count) in tokens {
        for key in &keys {
            if let Some(remaining) = buckets.get_mut(key).and_then(|bucket| bucket.get_mut(&token)) {
                let taken = count.min(*remaining);
                *remaining -= taken;
                count -= taken;
            }
        }
    }
    true
}

fn meets_representation(matched: usize, total: usize) -> bool {
    matched as f64 / total as f64 >= OCR_MERGE_POLICY.min_table_token_representation
}

/// Takes `tokens` out of `pool` when the pool holds at least
/// `OCR_MERGE_POLICY.min_table_token_representation` of them, so two texts cannot claim the same tokens.
/// Without verifiable tokens, preserve the original content. ~keep
#[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
pub(in crate::extractors::pdf) fn take_if_represented(
    tokens: ahash::AHashMap<String, usize>,
    pool: &mut ahash::AHashMap<String, usize>,
) -> bool {
    let total: usize = tokens.values().sum();
    if total == 0 {
        return false;
    }
    let matched: usize = tokens
        .iter()
        .map(|(token, count)| (*count).min(pool.get(token).copied().unwrap_or_default()))
        .sum();
    if !meets_representation(matched, total) {
        return false;
    }
    for (token, count) in tokens {
        if let Some(remaining) = pool.get_mut(&token) {
            *remaining = remaining.saturating_sub(count);
        }
    }
    true
}

/// Appends an element for each table whose text the element stream lacks, when the document prints no table
/// yet. The `withheld` tables get none: their text is known to print in the lines of a read. ~keep
pub(in crate::extractors::pdf) fn inject_unrepresented_table_elements(
    doc: &mut InternalDocument,
    allow_injection: bool,
    withheld: &ahash::AHashSet<u32>,
    table_source: impl Fn(&crate::types::Table) -> ElementSource,
) {
    if !allow_injection
        || doc
            .elements
            .iter()
            .any(|element| matches!(element.kind, ElementKind::Table { .. }))
    {
        return;
    }

    // The `Table`-element guard above only ever fires on the structured path;
    // `flat_pdf_document` builds nothing but `Paragraph`s, so on the flat path
    // every detected table was injected on top of native text that already
    // contained the words it was reconstructed from — the same content rendered
    // twice (pdfa_031). Inject only the tables whose cells are genuinely absent. ~keep
    let mut represented = element_token_buckets(doc);
    let unrepresented = (0..doc.tables.len() as u32)
        .filter_map(|table_index| {
            if withheld.contains(&table_index) {
                return None;
            }
            let table = &doc.tables[table_index as usize];
            let source = table_source(table);
            (!table_is_represented(table, source, &mut represented)).then_some((table_index, source))
        })
        .collect::<Vec<_>>();
    for (table_index, source) in unrepresented {
        let mut element = InternalElement::text(ElementKind::Table { table_index }, "", 0);
        element.source = Some(source);
        doc.push_element(element);
    }
}

/// Surface filled AcroForm/XFA field values in rendered content (issue #64).
///
/// `doc.form_fields` already reaches the typed `ExtractedDocument.form_fields`
/// API, but nothing renders it into `content`. For the plain-text path this is
/// usually harmless: `native::text`'s `append_missing_widget_values` already
/// splices Widget `/V` values into the flat native text before it is chopped
/// into `Paragraph` elements. But the *structured* path (Markdown/HTML/Djot,
/// built from `pdf::native::hierarchy`'s span segments) never sees that
/// splice — a filled, non-flattened form renders with none of its entered
/// values.
///
/// Follows `inject_unrepresented_table_elements`'s pattern: push one
/// `ElementKind::Paragraph` per field that has a non-empty value and no
/// occurrence of it, as a token of its own, on the field's page. Each occurrence
/// backs one field. That check keeps the plain-text path, which already has the
/// value, from getting a duplicate.
pub(super) fn inject_unrepresented_form_field_elements(
    doc: &mut InternalDocument,
    form_fields: &[crate::types::PdfFormField],
    hidden_form_fields: &std::collections::HashSet<usize>,
) {
    // How many occurrences of a value on a page already back a field.
    let mut backed = ahash::AHashMap::<(Option<u32>, &str), usize>::new();
    let read_elements = doc.elements.len();
    for (index, field) in form_fields.iter().enumerate() {
        if hidden_form_fields.contains(&index) {
            continue;
        }
        let Some(value) = field.value.as_ref().filter(|v| !v.is_empty()) else {
            continue;
        };
        let used = backed.entry((field.page, value.as_str())).or_default();
        let found = doc.elements[..read_elements]
            .iter()
            .filter(|element| field.page.is_none() || element.page.is_none() || element.page == field.page)
            .flat_map(|element| {
                element
                    .text
                    .match_indices(value.as_str())
                    .filter(move |(at, matched)| stands_alone(&element.text, *at, at + matched.len()))
            })
            .nth(*used)
            .is_some();
        if found {
            *used += 1;
            continue;
        }
        let display_name = if field.full_name.is_empty() {
            field.name.as_str()
        } else {
            field.full_name.as_str()
        };
        let mut element = InternalElement::text(ElementKind::Paragraph, format!("{display_name}: {value}"), 0);
        element.source = Some(ElementSource::Native);
        doc.push_element(element);
    }
}

#[cfg(test)]
mod form_field_tests {
    use super::*;

    fn field(name: &str, value: &str, page: u32) -> crate::types::PdfFormField {
        crate::types::PdfFormField {
            name: name.to_string(),
            full_name: name.to_string(),
            field_type: Default::default(),
            value: Some(value.to_string()),
            default_value: None,
            flags: 0,
            page: Some(page),
            bbox: None,
            max_length: None,
            tooltip: None,
        }
    }

    #[test]
    fn a_value_is_backed_only_by_a_whole_token_on_its_page_once() {
        let mut doc = InternalDocument::new("pdf");
        for (page, text) in [(1, "Tax year 2024, filed Yesterday"), (1, "Agreed: Yes"), (2, "7")] {
            let mut element = InternalElement::text(ElementKind::Paragraph, text, 0);
            element.page = Some(page);
            doc.push_element(element);
        }
        let fields = [
            field("dependants", "2", 1),
            field("agreed", "Yes", 1),
            field("confirmed", "Yes", 1),
            field("count", "7", 1),
            field("year", "2024", 1),
        ];

        inject_unrepresented_form_field_elements(&mut doc, &fields, &Default::default());

        let added: Vec<&str> = doc.elements[3..].iter().map(|element| element.text.as_str()).collect();
        assert_eq!(added, ["dependants: 2", "confirmed: Yes", "count: 7"]);
    }
}

#[cfg(test)]
mod table_source_tests {
    use super::*;

    #[test]
    fn injected_tables_keep_their_read_sources_and_skip_withheld_tables() {
        let mut doc = InternalDocument::new("pdf");
        for page_number in 1..=4 {
            doc.push_table(crate::types::Table {
                page_number,
                cells: vec![vec![format!("table {page_number}")]],
                ..Default::default()
            });
        }
        let withheld = ahash::AHashSet::from([2]);
        inject_unrepresented_table_elements(&mut doc, true, &withheld, |table| match table.page_number {
            1 => ElementSource::Native,
            2 => ElementSource::Ocr,
            _ => ElementSource::Vlm,
        });
        let inserted: Vec<_> = doc
            .elements
            .iter()
            .map(|element| match element.kind {
                ElementKind::Table { table_index } => (table_index, element.source),
                _ => panic!("expected an injected table"),
            })
            .collect();
        assert_eq!(
            inserted,
            [
                (0, Some(ElementSource::Native)),
                (1, Some(ElementSource::Ocr)),
                (3, Some(ElementSource::Vlm)),
            ]
        );
    }
}
