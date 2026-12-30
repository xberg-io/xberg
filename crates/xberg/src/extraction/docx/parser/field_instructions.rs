use std::ops::Range;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use super::OpenFields;
use crate::security::{SecurityBudget, SecurityError};

/// The instructions of the fields in a paragraph, from `begin` to `separate`.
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
    /// The bytes left where reading ahead stopped. Nothing before that is read ahead again.
    read_to: Option<usize>,
}

impl FieldInstructions {
    /// Read ahead when `field_char` is the first `begin` of a paragraph. `rest` is what follows it, and
    /// `open_fields` are those open there.
    pub(super) fn follow(
        &mut self,
        field_char: &BytesStart,
        rest: &[u8],
        open_fields: &OpenFields,
        budget: &mut SecurityBudget,
    ) -> Result<(), SecurityError> {
        if self.read_to.is_none_or(|end| rest.len() < end) && is_type(field_char, "begin") {
            let depth = budget.depth.clone();
            let read = instructions(rest, open_fields.clone(), budget);
            budget.depth = depth;
            let (left, end) = read?;
            (self.left, self.read_to) = (left, Some(end));
        }
        Ok(())
    }

    /// Whether the place with `left` bytes after it is in an instruction.
    pub(super) fn contain(&self, left: usize) -> bool {
        let next = self.left.partition_point(|instruction| instruction.start >= left);
        self.left.get(next).is_some_and(|instruction| left <= instruction.end)
    }
}

fn is_type(field_char: &BytesStart, name: &str) -> bool {
    field_char
        .attributes()
        .flatten()
        .any(|attr| attr.key.as_ref() == "w:fldCharType" && attr.value.as_ref() == name)
}

/// The instructions in the rest of a paragraph that starts after the `begin` of a field, and the bytes
/// left after it.
fn instructions(
    rest: &[u8],
    mut open_fields: OpenFields,
    budget: &mut SecurityBudget,
) -> Result<(Vec<Range<usize>>, usize), SecurityError> {
    let mut found: Vec<Range<usize>> = Vec::new();
    // Where each open field begins, until its separator.
    let mut open = vec![Some(rest.len())];
    // The fields open around a `mc:Fallback`. It is read instead of the `mc:Choice` or not at all, so
    // its fields only match each other.
    let mut around_fallback = Vec::new();
    // Inside a text box, whose paragraphs have fields of their own.
    let mut paragraphs = 0usize;
    // Inside `w:del` or `w:moveFrom`.
    let mut dropped = 0usize;
    let mut reader = Reader::from_reader(rest);
    reader.config_mut().check_end_names = false;
    reader.config_mut().allow_unmatched_ends = true;
    let mut buf = Vec::new();
    loop {
        budget.step()?;
        let event = reader.read_event_into(&mut buf);
        let left = reader.get_ref().len();
        match event {
            Ok(Event::Start(ref e)) => {
                budget.enter()?;
                match e.name().as_ref() {
                    "w:p" => paragraphs += 1,
                    "w:del" | "w:moveFrom" => dropped += 1,
                    "mc:Fallback" => around_fallback.push((std::mem::take(&mut open), open_fields.clone())),
                    _ => {}
                }
            }
            Ok(Event::End(ref e)) => {
                budget.leave();
                match e.name().as_ref() {
                    "w:p" if paragraphs == 0 => return Ok((found, left)),
                    "w:p" => paragraphs -= 1,
                    "w:del" | "w:moveFrom" => dropped = dropped.saturating_sub(1),
                    "mc:Fallback" => match around_fallback.pop() {
                        Some(around) => (open, open_fields) = around,
                        None => open.clear(),
                    },
                    _ => {}
                }
            }
            Ok(Event::Eof) | Err(_) => return Ok((found, left)),
            _ => {}
        }
        if let Ok(Event::Start(ref e) | Event::Empty(ref e)) = event
            && paragraphs == 0
            && e.name().as_ref() == "w:fldChar"
            && !open_fields.is_dropped(e, dropped > 0)
        {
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
        buf.clear();
    }
}
