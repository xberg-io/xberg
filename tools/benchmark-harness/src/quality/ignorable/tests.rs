use super::*;

fn blocks(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|text| text.to_string()).collect()
}

#[test]
fn parses_block_texts_and_drops_empty_ones() {
    let json = r#"{"schema_version": 1, "source": "omnidocbench", "blocks": [
        {"category_type": "header", "furniture": true, "text": "Journal of Testing"},
        {"category_type": "page_number", "furniture": true, "text": " - "},
        {"category_type": "figure_caption", "furniture": false, "text": "Figure 1: A cat"},
        {"category_type": "footer", "furniture": true}
    ]}"#;
    assert_eq!(
        parse_ignorable_sidecar(json).unwrap(),
        blocks(&["Journal of Testing", "Figure 1: A cat"])
    );
}

#[test]
fn removes_matching_paragraphs_and_lines() {
    let extracted = "Journal of Testing\n\nThe body text stays.\nPage 12\n\n## Figure 1: A cat.\n\nMore body.";
    let ignorable = blocks(&["Journal of  Testing", "Page 12", "Figure 1: A cat"]);
    assert_eq!(
        remove_ignorable_spans(extracted, &ignorable),
        "The body text stays.\n\nMore body."
    );
}

#[test]
fn near_matches_are_removed_but_distant_text_is_kept() {
    // "journal0ftesting" is 1 edit from the 16-character key "journaloftesting": 1/16 < 0.25.
    let ignorable = blocks(&["journal of testing"]);
    assert_eq!(remove_ignorable_spans("journal 0f testing\n\nbody", &ignorable), "body");
    assert_eq!(
        remove_ignorable_spans("a journal about testing methods", &ignorable),
        "a journal about testing methods"
    );
}

#[test]
fn table_rows_are_never_removed_line_by_line() {
    let extracted = "| year | value |\n|---|---|\n| 12 | 7 |\n12";
    let ignorable = blocks(&["12"]);
    assert_eq!(
        remove_ignorable_spans(extracted, &ignorable),
        "| year | value |\n|---|---|\n| 12 | 7 |"
    );
}

#[test]
fn no_ignorable_blocks_leave_the_text_unchanged() {
    let extracted = "Header\r\n\r\nBody";
    assert_eq!(remove_ignorable_spans(extracted, &[]), extracted);
}
