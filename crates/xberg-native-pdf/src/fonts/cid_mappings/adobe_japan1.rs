//! Adobe-Japan1 (Japanese) CID to Unicode mappings.
//!
//! Generated from Adobe cid2code.txt (UniJIS-UCS2-H + UTF16/UTF32 fallback)
//! Source: <https://github.com/adobe-type-tools/cmap-resources>
//!
//! Coverage: 15277 CID-to-Unicode mappings
//! Characters: JIS X 0208, JIS X 0212, Hiragana, Katakana, CJK Ideographs
//!
//! Adobe Technical Note #5078: Adobe-Japan1 Character Collection

/// Little-endian UTF-16 code unit of each CID from 0, zero where unmapped. Packed rather than
/// written as `phf` maps to keep the crate small to compile and ship.
static TABLE: &[u8] = include_bytes!("adobe_japan1.bin");

fn cid_to_unicode(cid: u16) -> Option<u32> {
    super::packed_lookup(TABLE, cid)
}

pub fn lookup(cid: u16) -> Option<u32> {
    if let Some(unicode) = cid_to_unicode(cid) {
        return Some(unicode);
    }

    match cid {
        0x3040..=0x309F => Some(cid as u32),
        0x30A0..=0x30FF => Some(cid as u32),
        0x4E00..=0x9FFF => Some(cid as u32),
        0xFF00..=0xFF5F => Some(cid as u32),
        0xFF65..=0xFF9F => Some(cid as u32),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ascii_range() {
        assert_eq!(lookup(1), Some(0x0020));
        assert_eq!(lookup(34), Some(0x0041));
        assert_eq!(lookup(91), Some(0x007A));
    }

    #[test]
    fn packed_table_holds_every_mapping() {
        super::super::assert_packed_table(cid_to_unicode, 15277, 0xb6f509a5f1a9d07d);
    }
}
