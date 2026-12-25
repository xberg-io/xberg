//! Adobe-GB1 (Simplified Chinese) CID to Unicode mappings.
//!
//! Generated from Adobe cid2code.txt (UniGB-UCS2-H + UTF16/UTF32 fallback)
//! Source: <https://github.com/adobe-type-tools/cmap-resources>
//!
//! Coverage: 29983 CID-to-Unicode mappings
//! Characters: GB 2312, GBK, GB 18030
//!
//! Adobe Technical Note #5079: Adobe-GB1 Character Collection

/// Little-endian UTF-16 code unit of each CID from 0, zero where unmapped. Packed rather than
/// written as `phf` maps to keep the crate small to compile and ship.
static TABLE: &[u8] = include_bytes!("adobe_gb1.bin");

fn cid_to_unicode(cid: u16) -> Option<u32> {
    super::packed_lookup(TABLE, cid)
}

pub fn lookup(cid: u16) -> Option<u32> {
    if let Some(unicode) = cid_to_unicode(cid) {
        return Some(unicode);
    }

    match cid {
        0x4E00..=0x9FFF => Some(cid as u32),
        0x3400..=0x4DBF => Some(cid as u32),
        0x2E80..=0x2EFF => Some(cid as u32),
        0x3000..=0x303F => Some(cid as u32),
        0xF900..=0xFAFF => Some(cid as u32),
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
        super::super::assert_packed_table(cid_to_unicode, 29983, 0x7d97b1daa9de05f9);
    }
}
