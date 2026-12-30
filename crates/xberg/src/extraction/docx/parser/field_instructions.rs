use std::ops::Range;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::security::{SecurityBudget, SecurityError};

/// The instructions of the fields in the current paragraph, from `begin` to `separate`.
///
/// Word doesn't show what stands there, such as the result of a field nested in the instruction. A
/// field without a separator has no instruction here: Word shows the inner result then
/// (`GOTOBUTTON`), or the file is damaged. That is only known once the separator is found, so the
/// first field of a paragraph looks ahead to the end of the paragraph.
#[derive(Default)]
pub(super) struct FieldInstructions {
    /// Each instruction as the bytes left to read at its separator and at its begin, in document
    /// order. None is inside another.
    left: Vec<Range<usize>>,
    is_read: bool,
}

impl FieldInstructions {
    /// Read ahead when `field_char` is the first `begin` of the paragraph. `rest` is what follows it.
    pub(super) fn follow(
        &mut self,
        field_char: &BytesStart,
        rest: &[u8],
        budget: &mut SecurityBudget,
    ) -> Result<(), SecurityError> {
        if !self.is_read && is_type(field_char, "begin") {
            self.is_read = true;
            self.left = instructions(rest, budget)?;
        }
        Ok(())
    }

    pub(super) fn end_paragraph(&mut self) {
        self.left.clear();
        self.is_read = false;
    }

    /// Whether an element that is part of an instruction would be shown outside of one. `left` is
    /// the number of bytes after its tag.
    pub(super) fn hide(&self, element: &BytesStart, left: usize) -> bool {
        let next = self.left.partition_point(|instruction| instruction.start >= left);
        self.left.get(next).is_some_and(|instruction| left < instruction.end)
            && matches!(
                element.name().as_ref(),
                "w:t"
                    | "w:sym"
                    | "w:noBreakHyphen"
                    | "w:tab"
                    | "w:ptab"
                    | "w:br"
                    | "w:cr"
                    | "w:lastRenderedPageBreak"
                    | "w:footnoteReference"
                    | "w:endnoteReference"
                    | "w:commentReference"
                    | "w:drawing"
                    | "w:pict"
                    | "m:oMath"
                    | "m:oMathPara"
            )
    }
}

fn is_type(field_char: &BytesStart, name: &str) -> bool {
    field_char
        .attributes()
        .flatten()
        .any(|attr| attr.key.as_ref() == "w:fldCharType" && attr.value.as_ref() == name)
}

/// The instructions in the rest of a paragraph that starts after the `begin` of a field.
fn instructions(rest: &[u8], budget: &mut SecurityBudget) -> Result<Vec<Range<usize>>, SecurityError> {
    let mut found: Vec<Range<usize>> = Vec::new();
    // Where each open field begins, until its separator.
    let mut open = vec![Some(rest.len())];
    // Inside a text box, whose paragraphs have fields of their own, or inside removed text.
    let mut other_content = 0usize;
    let mut reader = Reader::from_reader(rest);
    reader.config_mut().check_end_names = false;
    reader.config_mut().allow_unmatched_ends = true;
    let mut buf = Vec::new();
    loop {
        budget.step()?;
        let event = reader.read_event_into(&mut buf);
        let left = reader.get_ref().len();
        match event {
            Ok(Event::Start(ref e)) if is_other_content(e.name().as_ref()) => other_content += 1,
            Ok(Event::End(ref e)) if is_other_content(e.name().as_ref()) => {
                let Some(depth) = other_content.checked_sub(1) else {
                    return Ok(found);
                };
                other_content = depth;
            }
            Ok(Event::Start(ref e) | Event::Empty(ref e)) if other_content == 0 && e.name().as_ref() == "w:fldChar" => {
                if is_type(e, "begin") {
                    open.push(Some(left));
                } else if is_type(e, "separate") {
                    if let Some(begin) = open.last_mut().and_then(Option::take) {
                        // Those inside this one are part of it.
                        while found.last().is_some_and(|inner| inner.end < begin) {
                            found.pop();
                        }
                        found.push(left..begin);
                    }
                } else if is_type(e, "end") {
                    open.pop();
                }
            }
            Ok(Event::Eof) | Err(_) => return Ok(found),
            _ => {}
        }
        buf.clear();
    }
}

fn is_other_content(name: &str) -> bool {
    matches!(name, "w:p" | "w:del" | "w:moveFrom")
}
