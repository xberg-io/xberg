use super::super::*;

/// The scan for a letter of a script written without word spaces reads only the text added since its
/// last read, keeps what it found there, and reads a text that got shorter again from its start.
#[test]
fn test_spaceless_scan_reads_the_new_text_and_a_shorter_text_again() {
    let extractor = TextExtractor::new();
    let mut buffer = TjBuffer::new(extractor.state_stack.current(), None, None);
    buffer.unicode.push_str("ab");
    assert!(!buffer.holds_spaceless_letter(), "Latin letters only");
    buffer.unicode.push('\u{0E01}');
    assert!(buffer.holds_spaceless_letter(), "a Thai letter added");
    buffer.unicode.push('c');
    assert!(buffer.holds_spaceless_letter(), "the Thai letter read before");
    buffer.unicode.truncate(2);
    assert!(
        !buffer.holds_spaceless_letter(),
        "the text cut back to its Latin letters"
    );
}
