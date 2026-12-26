//! The graphics-state stack outlives the content walk that reads one stream or one operator.

use super::super::*;

/// The x translation and the stack depth the extractor is left with.
fn position(extractor: &TextExtractor) -> (f32, usize) {
    (extractor.state_stack.current().ctm.e, extractor.state_stack.depth())
}

#[test]
fn should_restore_in_a_later_stream_the_state_an_earlier_one_saved() {
    let mut extractor = TextExtractor::new();
    // The empty text object makes the parser hand over the `q` and `cm` it holds back.
    extractor.extract_text_spans(b"q 1 0 0 1 100 0 cm BT ET").unwrap();
    assert_eq!(position(&extractor), (100.0, 2));
    extractor.extract_text_spans(b"Q").unwrap();
    assert_eq!(position(&extractor), (0.0, 1));
}

#[test]
fn should_restore_the_saved_state_when_fed_one_operator_at_a_time() {
    let mut extractor = TextExtractor::new();
    let translate = Operator::Cm {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 100.0,
        f: 0.0,
    };
    extractor.execute_operator_public(Operator::SaveState).unwrap();
    extractor.execute_operator_public(translate).unwrap();
    assert_eq!(position(&extractor), (100.0, 2));
    extractor.execute_operator_public(Operator::RestoreState).unwrap();
    assert_eq!(position(&extractor), (0.0, 1));
}
