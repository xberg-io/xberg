//! Rich text payloads ([MS-ONE] 2.2.23 and 2.3.5).

use super::Result;
use crate::security::SecurityBudget;

/// Marks the number in a list format string. Bullet formats do not have it.
const NUMBER_PLACEHOLDER: [u8; 2] = 0xFFFD_u16.to_le_bytes();
const LINE_BREAK: char = '\u{B}';
/// Starts a field in the text. The field instruction follows, then the visible result.
const FIELD_START: char = '\u{FDDF}';
const SINGLE_BYTE_CHUNK: usize = 1024;
const HYPERLINK_INSTRUCTION: &str = "HYPERLINK \"";

pub(super) fn is_numbered(format: &[u8]) -> bool {
    format.as_chunks().0.contains(&NUMBER_PLACEHOLDER)
}

/// Decode a paragraph, keep the visible text and append the hyperlink targets to `links`. Text and
/// targets are charged before they are stored.
pub(super) fn decode_text(
    bytes: &[u8],
    unicode: bool,
    links: &mut Vec<String>,
    budget: &mut SecurityBudget,
) -> Result<String> {
    let mut decoder = Decoder {
        text: String::new(),
        instruction: None,
        links,
        budget,
    };
    if unicode {
        let (units, rest) = bytes.as_chunks();
        let units = units.iter().map(|unit| u16::from_le_bytes(*unit));
        let cut_off = (!rest.is_empty()).then_some(char::REPLACEMENT_CHARACTER);
        let chars = char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER));
        decoder.read(chars.chain(cut_off))?;
    } else {
        for chunk in bytes
            .split(|byte| *byte == 0)
            .next()
            .unwrap_or_default()
            .chunks(SINGLE_BYTE_CHUNK)
        {
            let (chunk, _) = encoding_rs::WINDOWS_1252.decode_without_bom_handling(chunk);
            decoder.read(chunk.chars())?;
        }
    }
    decoder.end_instruction()?;
    Ok(decoder.text)
}

struct Decoder<'a> {
    text: String,
    /// The field instruction read so far.
    instruction: Option<String>,
    links: &'a mut Vec<String>,
    budget: &'a mut SecurityBudget,
}

impl Decoder<'_> {
    fn read(&mut self, chars: impl Iterator<Item = char>) -> Result<()> {
        for c in chars.take_while(|c| *c != '\0') {
            match &mut self.instruction {
                Some(instruction) if instruction.len() >= HYPERLINK_INSTRUCTION.len() => {
                    if c == '"' {
                        let url = instruction.split_off(HYPERLINK_INSTRUCTION.len());
                        if !url.is_empty() {
                            self.links.push(url);
                        }
                        self.instruction = None;
                    } else {
                        self.budget.account_text(c.len_utf8())?;
                        instruction.push(c);
                    }
                }
                Some(instruction) if HYPERLINK_INSTRUCTION[instruction.len()..].starts_with(c) => instruction.push(c),
                _ => {
                    self.end_instruction()?;
                    if c == FIELD_START {
                        self.instruction = Some(String::new());
                    } else {
                        self.push_visible(c)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Text after a field start that is not a hyperlink instruction is visible.
    fn end_instruction(&mut self) -> Result<()> {
        let instruction = self.instruction.take().unwrap_or_default();
        for (index, c) in instruction.char_indices() {
            if index < HYPERLINK_INSTRUCTION.len() {
                self.push_visible(c)?;
            } else {
                // The target was charged when it was read.
                self.text.extend(visible(c));
            }
        }
        Ok(())
    }

    fn push_visible(&mut self, c: char) -> Result<()> {
        if let Some(c) = visible(c) {
            self.budget.account_text(c.len_utf8())?;
            self.text.push(c);
        }
        Ok(())
    }
}

/// The character to show, or `None` for a control character, an object placeholder or a
/// noncharacter that delimits fields.
fn visible(c: char) -> Option<char> {
    match c {
        LINE_BREAK => Some('\n'),
        '\n' | '\t' => Some(c),
        '\u{FFFC}' | '\u{FDD0}'..='\u{FDEF}' => None,
        c => (!c.is_control()).then_some(c),
    }
}
