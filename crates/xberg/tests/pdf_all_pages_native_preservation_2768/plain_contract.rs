use xberg::{
    ExtractedDocument,
    types::{
        PageContent,
        internal::{ElementKind, InternalDocument, InternalElement},
    },
};

pub(super) fn assert_page_ranges(document: &ExtractedDocument) {
    assert!(
        !document.content.contains("| --- |"),
        "Plain document has no table separator"
    );
    let pages = &document.pages;
    let structure = document.metadata.pages.as_ref().expect("page structure");
    let boundaries = &structure.boundaries;
    assert!(!pages.is_empty());
    assert_eq!(usize::try_from(structure.total_count).unwrap(), pages.len());
    assert_eq!(boundaries.len(), pages.len());
    let mut end = 0;
    for (page, boundary) in pages.iter().zip(boundaries) {
        assert_eq!(boundary.page_number, page.page_number);
        assert!(!page.content.is_empty());
        assert!(!page.content.contains("| --- |"), "Plain page has no table separator");
        let gap = document
            .content
            .get(end..boundary.byte_start)
            .expect("ordered UTF-8 ranges");
        assert!(gap.chars().all(char::is_whitespace), "no text is lost between pages");
        assert_eq!(
            document.content.get(boundary.byte_start..boundary.byte_end),
            Some(page.content.as_str()),
            "the complete page body equals its valid UTF-8 content range"
        );
        end = boundary.byte_end;
    }
    assert!(document.content[end..].chars().all(char::is_whitespace));
    assert!(
        document
            .processing_warnings
            .iter()
            .all(|warning| warning.source != "page_boundaries")
    );
}

fn forced_table_block(recognized: &PageContent) -> &str {
    assert_eq!(recognized.tables.len(), 1);
    let mut table_document = InternalDocument::new("pdf");
    let table_index = table_document.push_table(recognized.tables[0].as_ref().clone());
    table_document.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0));
    let rendered = ExtractedDocument::from(table_document);
    // Whole-document OCR also emits the cell text as individual paragraphs. ~keep
    let mut blocks = recognized
        .content
        .split("\n\n")
        .filter(|block| *block == rendered.content);
    let block = blocks
        .next()
        .expect("the forced page contains the complete Plain table");
    assert!(blocks.next().is_none(), "the forced page has one rendered table block");
    for witness in ["Six-Year Summary", "48,210", "102,228"] {
        assert!(block.contains(witness), "the rendered table contains {witness}");
    }
    block
}

/// The words of two or more letters or digits outside the table, sorted. The unbinarized second read adds
/// lines that no cell holds, and a mixed page and a whole-document read break them into paragraphs
/// differently. The noise filter of the whole-document read drops a cut-off `3,`. ~keep
fn words_outside_table<'a>(page: &'a PageContent, table: &str) -> Vec<&'a str> {
    let (before, after) = page.content.split_once(table).expect("the page holds the table");
    let mut words: Vec<&str> = before
        .split_whitespace()
        .chain(after.split_whitespace())
        .filter(|word| word.chars().filter(|character| character.is_alphanumeric()).count() >= 2)
        .collect();
    words.sort_unstable();
    words
}

/// The words outside the table after dropping one copy of each word of the table block.
/// Whole-document OCR also emits the cell text as paragraphs beside the table, which the mixed
/// page prints inside the table only. Comparing the remaining words still finds a missing line
/// such as `TOTAL GooDS`, whose `GooDS` is not a table word. ~keep
fn words_outside_table_without_table_words<'a>(page: &'a PageContent, table: &str) -> Vec<&'a str> {
    let mut emitted: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for word in table
        .split_whitespace()
        .filter(|word| word.chars().filter(|character| character.is_alphanumeric()).count() >= 2)
    {
        *emitted.entry(word).or_default() += 1;
    }
    let mut words = Vec::new();
    for word in words_outside_table(page, table) {
        if let Some(count) = emitted.get_mut(word)
            && *count > 0
        {
            *count -= 1;
            continue;
        }
        words.push(word);
    }
    words
}

pub(super) fn scanned_table_body_is_complete(actual: &PageContent, recognized: &PageContent) -> bool {
    let table = forced_table_block(recognized);
    actual
        .content
        .strip_prefix(table)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("\n\n"))
        && words_outside_table_without_table_words(actual, table)
            == words_outside_table_without_table_words(recognized, table)
}

pub(super) fn assert_scanned_table_body(actual: &PageContent, recognized: &PageContent) {
    assert!(
        scanned_table_body_is_complete(actual, recognized),
        "the mixed page is the forced Plain table block and the lines read outside its cells\nmixed page:\n{}\nforced page:\n{}",
        actual.content,
        recognized.content
    );
}
