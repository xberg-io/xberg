//! Adobe-CNS1 (Traditional Chinese) CID to Unicode mappings.
//!
//! Generated from Adobe cid2code.txt (UniCNS-UCS2-H + UTF16/UTF32 fallback)
//! Source: <https://github.com/adobe-type-tools/cmap-resources>
//!
//! Coverage: 18610 CID-to-Unicode mappings
//! Characters: CNS 11643, Big5
//!
//! Adobe Technical Note #5080: Adobe-CNS1 Character Collection

/// Little-endian UTF-16 code unit of each CID from 0, zero where unmapped. Packed rather than
/// written as `phf` maps to keep the crate small to compile and ship.
static TABLE: &[u8] = include_bytes!("adobe_cns1.bin");

fn cid_to_unicode(cid: u16) -> Option<u32> {
    super::packed_lookup(TABLE, cid)
}

pub fn lookup(cid: u16) -> Option<u32> {
    if let Some(unicode) = cid_to_unicode(cid) {
        return Some(unicode);
    }

    match cid {
        0x3100..=0x312F => Some(cid as u32),
        0x4E00..=0x9FFF => Some(cid as u32),
        0x3400..=0x4DBF => Some(cid as u32),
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
        super::super::assert_packed_table(cid_to_unicode, 18610, 0xe3e05adcfcb739af);
    }
}
