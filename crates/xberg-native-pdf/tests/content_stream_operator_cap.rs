//! The operator cap of the text-only content-stream parser.
//!
//! A stream of up to 256 KiB counts every operator against the cap. In a longer stream the cap applies to each
//! text object alone, so a run of `q`, `cm` and `gs` before its text cannot use up the cap, and text objects that
//! are each under the cap are read in full however many there are.
//!
//! The cap is process-global, so every test in this file holds the same lock for as long as it
//! changes the cap.

use std::sync::{Mutex, MutexGuard, PoisonError};

use xberg_native_pdf::content::parser::set_max_ops_per_stream;
use xberg_native_pdf::content::{Operator, parse_and_execute_text_only};

/// The size above which only the operators of text objects count.
const LARGE_STREAM_BYTES: usize = 256 * 1024;
const TEXT: &str = "BT /F1 12 Tf (A) Tj ET";
/// Operators outside a text object, each of which the parser reads by a different route.
const GRAPHICS_UNITS: [&str; 4] = ["1 0 0 1 0 0 cm ", "/G0 gs ", "q 1 0 0 1 0 0 cm ", "q "];

static CAP_LOCK: Mutex<()> = Mutex::new(());

/// Sets the cap while it lives and puts the previous cap back after, also when the test panics.
struct Cap {
    previous: Option<usize>,
    _lock: MutexGuard<'static, ()>,
}

impl Cap {
    fn set(limit: usize) -> Self {
        let lock = CAP_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let previous = set_max_ops_per_stream(Some(limit));
        Self { previous, _lock: lock }
    }

    /// Holds the lock with the built-in cap of 1,000,000 operators in force.
    fn built_in() -> Self {
        let lock = CAP_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let previous = set_max_ops_per_stream(None);
        Self { previous, _lock: lock }
    }
}

impl Drop for Cap {
    fn drop(&mut self) {
        set_max_ops_per_stream(self.previous);
    }
}

/// A stream of `len` bytes: `head`, white space, `tail`.
fn stream_of_len(head: &str, tail: &str, len: usize) -> Vec<u8> {
    let spaces = len
        .checked_sub(head.len() + tail.len())
        .expect("the stream must fit its length");
    let stream = format!("{head}{}{tail}", " ".repeat(spaces));
    assert_eq!(stream.len(), len);
    stream.into_bytes()
}

/// How many strings the parser shows from `stream`.
fn shown_strings(stream: &[u8]) -> usize {
    let mut shown = 0;
    parse_and_execute_text_only(stream, |op| {
        if matches!(op, Operator::Tj { .. }) {
            shown += 1;
        }
        Ok(())
    })
    .expect("the stream parses");
    shown
}

#[test]
fn a_stream_of_256_kib_counts_every_operator() {
    for unit in GRAPHICS_UNITS {
        let stream = stream_of_len(&unit.repeat(10), TEXT, LARGE_STREAM_BYTES);
        {
            let _cap = Cap::set(1_000);
            assert_eq!(shown_strings(&stream), 1, "control: {unit:?} under a cap of 1000");
        }
        let _cap = Cap::set(5);
        assert_eq!(
            shown_strings(&stream),
            0,
            "{unit:?} before the text did not use up the cap"
        );
    }
}

#[test]
fn a_stream_above_256_kib_counts_only_the_operators_of_text_objects() {
    for unit in GRAPHICS_UNITS {
        let stream = stream_of_len(&unit.repeat(10), TEXT, LARGE_STREAM_BYTES + 1);
        let _cap = Cap::set(5);
        assert_eq!(shown_strings(&stream), 1, "{unit:?} before the text used up the cap");
    }
}

#[test]
fn text_operators_reach_the_cap_in_a_stream_of_any_size() {
    // The cap of 4 stops the stream after BT, Tf and two strings.
    let text = "BT /F1 12 Tf (a) Tj (b) Tj (c) Tj ET";
    for len in [text.len(), LARGE_STREAM_BYTES + 1] {
        let stream = stream_of_len("", text, len);
        let _cap = Cap::set(4);
        assert_eq!(shown_strings(&stream), 2, "a stream of {len} bytes");
    }
}

#[test]
fn a_stream_above_256_kib_of_text_objects_each_under_the_cap_is_read_in_full() {
    // Each text object holds five operators and the cap is 10, but the six objects hold thirty together.
    let object = "BT /F1 12 Tf (a) Tj (b) Tj ET ";
    let objects = object.repeat(6);
    let _cap = Cap::set(10);
    let large = stream_of_len("", &objects, LARGE_STREAM_BYTES + 1);
    assert_eq!(shown_strings(&large), 12);
    let small = stream_of_len("", &objects, objects.len());
    assert_eq!(
        shown_strings(&small),
        4,
        "control: up to 256 KiB the cap counts the whole stream"
    );
}

/// The operators the parser hands to the handler, in order.
fn operators_of(stream: &[u8]) -> Vec<Operator> {
    let mut seen = Vec::new();
    parse_and_execute_text_only(stream, |op| {
        seen.push(op);
        Ok(())
    })
    .expect("the stream parses");
    seen
}

/// `first`, then white space, then `second`: a stream just above 256 KiB.
fn large_stream_of(first: &[u8], second: &[u8]) -> Vec<u8> {
    let mut stream = first.to_vec();
    stream.resize(LARGE_STREAM_BYTES + 1, b' ');
    stream.extend_from_slice(second);
    stream
}

#[test]
fn a_large_stream_keeps_its_text_after_more_open_parentheses_than_the_error_limit() {
    // 1500 unbalanced `(` lie between the rotating `cm` and the text: more than the 1024 errors in a row that end
    // a stream up to 256 KiB. The text keeps the rotation of the `cm`.
    let mut head = b"q 0 1 -1 0 612 0 cm ".to_vec();
    head.extend(std::iter::repeat_n(b'(', 1500));
    head.push(b'\n');
    let stream = large_stream_of(&head, b"BT (Hello) Tj ET Q");
    let operators = operators_of(&stream);
    let shown = operators.iter().filter(|op| matches!(op, Operator::Tj { .. })).count();
    assert_eq!(shown, 1, "the text after the open parentheses");
    let rotated = operators.iter().any(|op| {
        matches!(
            op,
            Operator::Cm { a, b, c, d, e, f }
                if (*a, *b, *c, *d, *e, *f) == (0.0, 1.0, -1.0, 0.0, 612.0, 0.0)
        )
    });
    assert!(rotated, "the text lost the cm before the open parentheses");
}

#[test]
fn a_large_stream_keeps_the_second_text_object_after_more_junk_than_the_error_limit() {
    // 1100 bytes of 0x80 between two text objects: the second text is still read.
    let mut stream = b"BT (a) Tj ET ".to_vec();
    stream.extend(std::iter::repeat_n(0x80_u8, 1100));
    let stream = large_stream_of(&stream, b" BT (b) Tj ET");
    assert_eq!(shown_strings(&stream), 2);
}

#[test]
fn a_large_stream_goes_on_after_junk_inside_a_text_object() {
    // The junk ends the text object it lies in, and the next text object is read.
    let mut stream = b"BT (a) Tj ".to_vec();
    stream.extend(std::iter::repeat_n(0x80_u8, 1100));
    let large = large_stream_of(&stream, b" ET BT (b) Tj ET");
    assert_eq!(shown_strings(&large), 2);
    let mut small = stream;
    small.extend_from_slice(b" ET BT (b) Tj ET");
    assert_eq!(
        shown_strings(&small),
        1,
        "control: up to 256 KiB too many errors in a row end the stream"
    );
}

#[test]
fn a_large_stream_counts_the_text_object_after_junk_alone() {
    // The junk ends the first text object, which has no `ET`, so the count restarts at the next `BT`: with a cap of 8
    // the seven strings of the second text object are all read. If the first text object stayed open, the second
    // `BT` would count against the first and the cap would end the stream after five of them.
    let _cap = Cap::set(8);
    let mut stream = b"BT (a) Tj ".to_vec();
    stream.extend(std::iter::repeat_n(0x80_u8, 1100));
    let large = large_stream_of(&stream, b" BT (b) Tj (c) Tj (d) Tj (e) Tj (f) Tj (g) Tj (h) Tj ET");
    assert_eq!(shown_strings(&large), 8);
}

#[test]
fn a_large_stream_of_forms_stops_at_one_million_operators() {
    // `Do` outnumbers `BT` here, so every operator counts against the cap, as it did before the two routes became one.
    let _cap = Cap::built_in();
    let stream = "q 1 0 0 1 0 0 cm /Fm0 Do Q ".repeat(400_000).into_bytes();
    assert!(stream.len() > LARGE_STREAM_BYTES);
    let mut calls = 0usize;
    parse_and_execute_text_only(&stream, |_| {
        calls += 1;
        Ok(())
    })
    .expect("the stream parses");
    assert_eq!(calls, 1_000_000);
}

#[test]
fn a_large_stream_of_graphics_before_its_text_keeps_the_text() {
    // Control for the test above: no `Do` at all, 1.2 million `q`, then one text object.
    let _cap = Cap::built_in();
    let mut stream = "q ".repeat(1_200_000).into_bytes();
    stream.extend_from_slice(b"BT (a) Tj ET");
    assert_eq!(shown_strings(&stream), 1);
}

#[test]
fn a_large_stream_keeps_the_form_that_follows_junk() {
    // The form is the next thing after 1100 bytes of 0x80: its name and its `Do` both reach the handler.
    let mut junk = b"q ".to_vec();
    junk.extend(std::iter::repeat_n(0x80_u8, 1100));
    let stream = large_stream_of(&junk, b" /Fm0 Do Q");
    let drawn = operators_of(&stream)
        .iter()
        .any(|op| matches!(op, Operator::Do { name } if name == "Fm0"));
    assert!(drawn, "the form after the junk was not drawn");
}

#[test]
fn a_large_stream_counts_every_operator_only_when_forms_far_outnumber_text_objects() {
    // Ten `q` before the text and a cap of 5. A stream of 60 `Do` and 10 `BT` is a stream of text objects with a few
    // forms, so the `q` do not count; a stream of 60 `Do` and one `BT` is one of forms, so they do.
    let _cap = Cap::set(5);
    let forms = "/Fm0 Do ".repeat(60);
    let objects = "BT (a) Tj ET ".repeat(10);
    let mixed = large_stream_of(format!("{}{forms}", "q ".repeat(10)).as_bytes(), objects.as_bytes());
    assert_eq!(shown_strings(&mixed), 10, "10 text objects among 60 forms");
    let drawings = large_stream_of(
        format!("{}{forms}", "q ".repeat(10)).as_bytes(),
        "BT (a) Tj ET".as_bytes(),
    );
    assert_eq!(shown_strings(&drawings), 0, "one text object among 60 forms");
    let few = large_stream_of(
        format!("{}{}", "q ".repeat(10), "/Fm0 Do ".repeat(40)).as_bytes(),
        "BT (a) Tj ET".as_bytes(),
    );
    assert_eq!(shown_strings(&few), 1, "one text object among 40 forms");
}

#[test]
fn a_large_stream_of_open_parentheses_before_its_text_is_read_in_bounded_time() {
    // 600,000 unbalanced `(` after a `q`: the read of the `q` and the junk must not take a step per junk byte for
    // each of the junk bytes.
    let mut head = b"q ".to_vec();
    head.extend(std::iter::repeat_n(b'(', 600_000));
    head.push(b'\n');
    let stream = large_stream_of(&head, b"BT (a) Tj ET Q");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(shown_strings(&stream));
    });
    let shown = receiver
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("the stream was not read within 60 seconds");
    assert_eq!(shown, 1);
}
