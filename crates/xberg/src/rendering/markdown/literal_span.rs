//! Literal spans: block math and code that `finish_markdown`'s text passes must leave as comrak wrote them.
//!
//! The writer marks each span with two Unicode noncharacters and `finish_markdown` cuts the marked spans out
//! while its passes run. The cut is taken from the output, so a container prefix comrak wrote inside a span
//! comes back with it. Document text may hold the same characters, so the writer replaces them first.

/// Opens a literal span.
pub(in crate::rendering) const OPEN: char = '\u{FDD0}';
/// Closes a literal span.
pub(in crate::rendering) const CLOSE: char = '\u{FDD1}';

/// `text` with each marker replaced by U+FFFD, or `None` when it holds none. Applied to every string
/// of the document before anything is marked, so every marker in the output is one the writer wrote.
pub(in crate::rendering) fn without_markers(text: &str) -> Option<String> {
    text.contains([OPEN, CLOSE])
        .then(|| text.replace([OPEN, CLOSE], "\u{FFFD}"))
}

/// `text` marked as one literal span. The closer goes before a final line terminator: a code block
/// literal ends in one, a closer on a line of its own would add an empty line to the block, and
/// comrak reads a `\r` not followed by `\n` as a line break of its own.
pub(in crate::rendering) fn mark(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let terminator = if text.ends_with("\r\n") {
        2
    } else {
        usize::from(text.ends_with('\n'))
    };
    let (body, end) = text.split_at(text.len() - terminator);
    format!("{OPEN}{body}{CLOSE}{end}")
}

/// `output` with each literal span replaced by `OPEN`, its index and `CLOSE`, and the spans in order.
/// A span runs from an opener to the next closer; any other marker is copied through.
pub(super) fn mask(output: String) -> (String, Vec<String>) {
    if !output.contains(OPEN) {
        return (output, Vec::new());
    }
    let mut masked = String::with_capacity(output.len());
    let mut spans = Vec::new();
    let mut rest = output.as_str();
    while let Some(start) = rest.find(OPEN) {
        let body = &rest[start + OPEN.len_utf8()..];
        let Some(end) = body.find(CLOSE) else {
            break;
        };
        masked.push_str(&rest[..start]);
        masked.push(OPEN);
        masked.push_str(&spans.len().to_string());
        masked.push(CLOSE);
        spans.push(body[..end].to_string());
        rest = &body[end + CLOSE.len_utf8()..];
    }
    masked.push_str(rest);
    (masked, spans)
}

/// `masked` with each placeholder `mask` left replaced by its span; an opener that starts no
/// placeholder is copied through.
pub(super) fn restore(masked: String, spans: &[String]) -> String {
    if spans.is_empty() {
        return masked;
    }
    let mut out = String::with_capacity(masked.len() + spans.iter().map(String::len).sum::<usize>());
    let mut pieces = masked.split(OPEN);
    out.push_str(pieces.next().unwrap_or_default());
    for piece in pieces {
        let placeholder = piece
            .split_once(CLOSE)
            .and_then(|(index, tail)| Some((spans.get(index.parse::<usize>().ok()?)?, tail)));
        match placeholder {
            Some((span, tail)) => {
                out.push_str(span);
                out.push_str(tail);
            }
            None => {
                out.push(OPEN);
                out.push_str(piece);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(output: &str) -> (String, Vec<String>, String) {
        let (masked, spans) = mask(output.to_string());
        let restored = restore(masked.clone(), &spans);
        (masked, spans, restored)
    }

    #[test]
    fn should_mask_adjacent_spans_and_spans_at_both_ends() {
        let output = format!("{OPEN}a\\_b{CLOSE}{OPEN}c{CLOSE} x\\_y {OPEN}\\*{CLOSE}");
        let (masked, spans, restored) = round_trip(&output);
        assert_eq!(masked, format!("{OPEN}0{CLOSE}{OPEN}1{CLOSE} x\\_y {OPEN}2{CLOSE}"));
        assert_eq!(spans, ["a\\_b", "c", "\\*"]);
        assert_eq!(restored, "a\\_bc x\\_y \\*");
    }

    #[test]
    fn should_copy_a_closer_outside_a_span_and_an_unclosed_opener_through() {
        let output = format!("a{CLOSE}b {OPEN}c{CLOSE} d{OPEN}e");
        let (masked, spans, restored) = round_trip(&output);
        assert_eq!(masked, format!("a{CLOSE}b {OPEN}0{CLOSE} d{OPEN}e"));
        assert_eq!(spans, ["c"]);
        assert_eq!(restored, format!("a{CLOSE}b c d{OPEN}e"));
    }

    #[test]
    fn should_put_the_closer_before_a_final_line_terminator() {
        assert_eq!(mark("a\nb\n"), format!("{OPEN}a\nb{CLOSE}\n"));
        assert_eq!(mark("a\r\nb\r\n"), format!("{OPEN}a\r\nb{CLOSE}\r\n"));
        assert_eq!(mark("a"), format!("{OPEN}a{CLOSE}"));
        assert_eq!(mark(""), "");
    }

    #[test]
    fn should_replace_markers_with_the_replacement_character() {
        assert_eq!(
            without_markers(&format!("a{OPEN}b{CLOSE}")).as_deref(),
            Some("a\u{FFFD}b\u{FFFD}")
        );
        assert_eq!(without_markers("ab"), None);
    }
}
