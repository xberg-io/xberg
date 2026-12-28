//! Adobe-Korea1 (Korean) CID to Unicode mappings.
//!
//! Generated from Adobe cid2code.txt (UniKS-UCS2-H + UTF16/UTF32 fallback)
//! Source: <https://github.com/adobe-type-tools/cmap-resources>
//!
//! Coverage: 17097 CID-to-Unicode mappings
//! Characters: KS X 1001, Hangul syllables, Hanja
//!
//! Adobe Technical Note #5093: Adobe-Korea1 Character Collection

/// Little-endian UTF-16 code unit of each CID from 0, zero where unmapped. Packed rather than
/// written as `phf` maps to keep the crate small to compile and ship.
static TABLE: &[u8] = include_bytes!("adobe_korea1.bin");

fn cid_to_unicode(cid: u16) -> Option<u32> {
    super::packed_lookup(TABLE, cid)
}

pub fn lookup(cid: u16) -> Option<u32> {
    if let Some(unicode) = cid_to_unicode(cid) {
        return Some(unicode);
    }

    match cid {
        0x1100..=0x11FF => Some(cid as u32),
        0x3130..=0x318F => Some(cid as u32),
        0xAC00..=0xD7AF => Some(cid as u32),
        0xA960..=0xA97F => Some(cid as u32),
        0xD7B0..=0xD7FF => Some(cid as u32),
        0x4E00..=0x9FFF => Some(cid as u32),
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
        super::super::assert_packed_table(cid_to_unicode, 17097, 0x1ce5b5cd2d2f5569);
    }
}
