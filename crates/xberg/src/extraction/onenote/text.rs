//! Rich text payloads ([MS-ONE] 2.2.23 and 2.3.5).

/// Marks the number in a list format string. Bullet formats do not have it.
const NUMBER_PLACEHOLDER: [u8; 2] = 0xFFFD_u16.to_le_bytes();
const LINE_BREAK: char = '\u{B}';
/// Starts a field in the text. The field instruction follows, then the visible result.
const FIELD_START: char = '\u{FDDF}';
const HYPERLINK_INSTRUCTION: &str = "HYPERLINK \"";

pub(super) fn is_numbered(format: &[u8]) -> bool {
    format.as_chunks().0.contains(&NUMBER_PLACEHOLDER)
}

/// Decode a paragraph, keep the visible text and append the hyperlink targets to `links`.
pub(super) fn decode_text(bytes: &[u8], unicode: bool, links: &mut Vec<String>) -> String {
    let encoding = if unicode {
        encoding_rs::UTF_16LE
    } else {
        encoding_rs::WINDOWS_1252
    };
    let (raw, _) = encoding.decode_without_bom_handling(bytes);
    let mut rest = raw.split('\0').next().unwrap_or_default();
    let mut text = String::with_capacity(rest.len());
    while let Some(at) = rest.find(FIELD_START) {
        push_visible(&mut text, &rest[..at]);
        rest = &rest[at + FIELD_START.len_utf8()..];
        if let Some((url, result)) = rest
            .strip_prefix(HYPERLINK_INSTRUCTION)
            .and_then(|instruction| instruction.split_once('"'))
        {
            if !url.is_empty() {
                links.push(url.to_string());
            }
            rest = result;
        }
    }
    push_visible(&mut text, rest);
    text
}

/// Append text without control characters, object placeholders and the noncharacters that delimit fields.
fn push_visible(text: &mut String, raw: &str) {
    text.extend(raw.chars().filter_map(|c| match c {
        LINE_BREAK | '\n' => Some('\n'),
        '\t' => Some('\t'),
        '\u{FFFC}' | '\u{FDD0}'..='\u{FDEF}' => None,
        c if c.is_control() => None,
        c => Some(c),
    }));
}
