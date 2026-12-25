//! Decoder for Adobe's predefined `CNS-EUC-H` and `CNS-EUC-V` CMaps.
//!
//! CNS-EUC is not Big5: its codes map through the Adobe-CNS1 character
//! collection, where ASCII is one byte and CNS 11643 codes are two bytes in
//! plane 1 or four bytes for planes 2-3. Each code is translated to its CID
//! by the Adobe CMap ranges and then to Unicode by the Adobe-CNS1 table.

mod horizontal;
mod vertical;

use super::cid_mappings::lookup_adobe_cns1;

/// Decode one CNS-EUC character code. `vertical` selects the `CNS-EUC-V`
/// CID ranges, which differ for vertical presentation forms.
pub(crate) fn decode_cns_euc_char(char_code: u32, vertical: bool) -> Option<char> {
    if char_code < 0x80 {
        return char::from_u32(char_code);
    }
    lookup_cid(char_code, vertical)
        .and_then(cid_to_unicode)
        .and_then(char::from_u32)
}

fn lookup_cid(code: u32, vertical: bool) -> Option<u16> {
    let ranges = if vertical { vertical::RANGES } else { horizontal::RANGES };
    let index = ranges.partition_point(|&(start, _, _)| start <= code).checked_sub(1)?;
    let &(start, end, first_cid) = ranges.get(index)?;
    if code > end {
        return None;
    }
    let cid = u32::from(first_cid).checked_add(code - start)?;
    u16::try_from(cid).ok()
}

fn cid_to_unicode(cid: u16) -> Option<u32> {
    // Adobe's cid2code table has no Unicode column for these CNS 11643
    // symbols, though their EUC-TW code points are stable. ~keep
    match cid {
        124 => Some(0xFE33),
        125 => Some(0x2574),
        126 => Some(0xFE34),
        127 => Some(0xFE4F),
        255 => Some(0xFF0F),
        256 => Some(0xFF3C),
        13647 => Some(0xFF5E),
        _ => lookup_adobe_cns1(cid),
    }
}

#[cfg(test)]
mod tests {
    use super::decode_cns_euc_char;

    #[test]
    fn decodes_ascii_and_cns_plane_one_codes() {
        assert_eq!(decode_cns_euc_char(0x41, false), Some('A'));
        assert_eq!(decode_cns_euc_char(0xC4E3, false), Some('中'));
        assert_eq!(decode_cns_euc_char(0xC4E3, true), Some('中'));
        assert_eq!(decode_cns_euc_char(0x32, false), Some('2'));
    }

    #[test]
    fn decodes_four_byte_planes_and_vertical_forms() {
        assert_eq!(decode_cns_euc_char(0x8EA1A1A1, false), Some('\u{3000}'));
        assert_eq!(decode_cns_euc_char(0xA1AC, false), Some('\u{2026}'));
        assert_eq!(decode_cns_euc_char(0xA1AC, true), Some('\u{FE19}'));
        assert_eq!(decode_cns_euc_char(0x8EA1A1AC, true), Some('\u{FE19}'));
    }

    #[test]
    fn maps_cns_symbols_missing_from_cid2code() {
        assert_eq!(decode_cns_euc_char(0xA1BA, false), Some('\u{FE33}'));
        assert_eq!(decode_cns_euc_char(0xA1BA, true), Some('\u{FE33}'));
        assert_eq!(decode_cns_euc_char(0xA2DF, false), Some('\u{FF0F}'));
        assert_eq!(decode_cns_euc_char(0xA2C4, true), Some('\u{FF5E}'));
    }

    #[test]
    fn rejects_codes_outside_the_cns_euc_codespace() {
        assert_eq!(decode_cns_euc_char(0x81, false), None);
        assert_eq!(decode_cns_euc_char(0xA180, false), None);
        assert_eq!(decode_cns_euc_char(0x8EA14141, false), None);
        assert_eq!(decode_cns_euc_char(0x8E414445, false), None);
        assert_eq!(decode_cns_euc_char(0x8EA1A1, false), None);
    }
}
