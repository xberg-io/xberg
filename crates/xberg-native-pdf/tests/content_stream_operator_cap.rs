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
