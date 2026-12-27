//! Parses the `\x05HwpSummaryInformation` stream.
//!
//! This stream uses the exact same binary layout as the OLE `SummaryInformation`
//! property-set stream Microsoft Office documents carry (MS-OLEPS) — HWP just gives
//! the stream its own name. Verified against a real fixture
//! (`test_documents/hwp/converted_output.hwp`): its title/author/dates decode
//! correctly under this layout, including the `VT_LPWSTR`/`VT_FILETIME` value types
//! implemented here (#105).

use super::model::SummaryInfo;
use crate::extraction::ole::{PropertyValue, parse_property_set, property_set_count, utf16le_units};
use crate::utils::datetime::filetime_to_rfc3339;

const PIDSI_TITLE: u32 = 2;
const PIDSI_SUBJECT: u32 = 3;
const PIDSI_AUTHOR: u32 = 4;
const PIDSI_KEYWORDS: u32 = 5;
const PIDSI_COMMENTS: u32 = 6;
const PIDSI_LASTAUTHOR: u32 = 8;
const PIDSI_CREATE_DTM: u32 = 12;
const PIDSI_LASTSAVE_DTM: u32 = 13;

/// Parses the property-set stream, returning `None` only when the stream is too
/// malformed to identify a single property set — an individual unreadable property
/// is simply skipped, matching "preserve partial results on failure" (never let one
/// bad property blank out an otherwise-good title/author).
pub(crate) fn parse_summary_information(data: &[u8]) -> Option<SummaryInfo> {
    if property_set_count(data)? == 0 {
        return None;
    }

    // Only the first property set is used — HWP's SummaryInformation, like Office's,
    // carries exactly one (a second, "DocumentSummaryInformation"-style set would
    // live in a different stream entirely).
    let mut info = SummaryInfo::default();
    for (property_id, value) in parse_property_set(data)? {
        let string = || value.and_then(string_property);
        let filetime = || value.and_then(filetime_property);

        match property_id {
            PIDSI_TITLE => info.title = string(),
            PIDSI_SUBJECT => info.subject = string(),
            PIDSI_AUTHOR => info.author = string(),
            PIDSI_KEYWORDS => info.keywords = string(),
            PIDSI_COMMENTS => info.comments = string(),
            PIDSI_LASTAUTHOR => info.last_author = string(),
            PIDSI_CREATE_DTM => info.created = filetime(),
            PIDSI_LASTSAVE_DTM => info.modified = filetime(),
            _ => {}
        }
    }

    Some(info)
}

/// Decodes a string value without its trailing NULs, returning `None` for an empty
/// string (an empty title/author is equivalent to "not present" for our purposes) or
/// any other type.
fn string_property(value: PropertyValue<'_>) -> Option<String> {
    let text = match value {
        PropertyValue::Lpwstr(bytes) => String::from_utf16_lossy(&utf16le_units(bytes).collect::<Vec<_>>()),
        // No codepage table is available for the non-Unicode variant, so this is
        // decoded as UTF-8 with lossy replacement rather than left unsupported —
        // correct for the common case (ASCII/UTF-8 producers) and at least
        // readable, rather than silently empty, for others.
        PropertyValue::Lpstr(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        PropertyValue::FileTime(_) => return None,
    };
    let trimmed = text.trim_end_matches('\u{0}');
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Converts a `VT_FILETIME` value to an RFC 3339 UTC timestamp. Returns `None` for
/// any other type, a zero `FILETIME` (HWP uses this to mean "unset") or a value
/// predating the Unix epoch.
fn filetime_property(value: PropertyValue<'_>) -> Option<String> {
    match value {
        PropertyValue::FileTime(filetime) => filetime_to_rfc3339(filetime),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extraction::ole::{VT_FILETIME, VT_LPWSTR};

    fn utf16le(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    }

    /// Builds a minimal property-set stream with one property set holding the given
    /// `(property_id, value_bytes)` entries, where `value_bytes` already includes the
    /// leading `VT_*` type u32.
    fn build_stream(properties: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut data = vec![0u8; 28]; // byte order + version + OS + CLSID + count
        data[24..28].copy_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&[0u8; 16]); // FMTID (unused by the parser)
        let first_set_offset = data.len() as u32 + 4;
        data.extend_from_slice(&first_set_offset.to_le_bytes());

        let header_len = 8 + properties.len() * 8;
        let mut values = Vec::new();
        let mut entries = Vec::new();
        for (id, value) in properties {
            entries.push((*id, (header_len + values.len()) as u32));
            values.extend_from_slice(value);
        }

        let property_set_len = header_len + values.len();
        data.extend_from_slice(&(property_set_len as u32).to_le_bytes());
        data.extend_from_slice(&(properties.len() as u32).to_le_bytes());
        for (id, offset) in entries {
            data.extend_from_slice(&id.to_le_bytes());
            data.extend_from_slice(&offset.to_le_bytes());
        }
        data.extend_from_slice(&values);
        data
    }

    fn lpwstr_value(s: &str) -> Vec<u8> {
        let units = utf16le(s);
        let mut v = VT_LPWSTR.to_le_bytes().to_vec();
        v.extend_from_slice(&((s.encode_utf16().count()) as u32).to_le_bytes());
        v.extend_from_slice(&units);
        v
    }

    fn filetime_value(filetime: u64) -> Vec<u8> {
        let mut v = VT_FILETIME.to_le_bytes().to_vec();
        v.extend_from_slice(&(filetime as u32).to_le_bytes());
        v.extend_from_slice(&((filetime >> 32) as u32).to_le_bytes());
        v
    }

    #[test]
    fn should_decode_title_and_author_from_lpwstr() {
        let stream = build_stream(&[
            (PIDSI_TITLE, lpwstr_value("강사위촉계약서(예시)")),
            (PIDSI_AUTHOR, lpwstr_value("jinsol")),
        ]);
        let info = parse_summary_information(&stream).expect("must parse");
        assert_eq!(info.title.as_deref(), Some("강사위촉계약서(예시)"));
        assert_eq!(info.author.as_deref(), Some("jinsol"));
    }

    #[test]
    fn should_return_none_for_empty_string_property() {
        let stream = build_stream(&[(PIDSI_SUBJECT, lpwstr_value(""))]);
        let info = parse_summary_information(&stream).expect("must parse");
        assert_eq!(info.subject, None);
    }

    #[test]
    fn should_convert_filetime_to_rfc3339_using_verified_real_values() {
        // Ground truth cross-checked against Python: datetime(1601,1,1) +
        // timedelta(microseconds=filetime // 10). ~keep
        assert_eq!(
            filetime_to_rfc3339(133_642_875_584_630_000),
            Some("2024-07-01T06:05:58.463Z".to_string())
        );
        assert_eq!(
            filetime_to_rfc3339(133_643_667_597_550_000),
            Some("2024-07-02T04:05:59.755Z".to_string())
        );
    }

    #[test]
    fn should_map_zero_filetime_to_none() {
        assert_eq!(filetime_to_rfc3339(0), None);
    }

    #[test]
    fn should_decode_created_and_modified_dates() {
        let stream = build_stream(&[
            (PIDSI_CREATE_DTM, filetime_value(133_642_875_584_630_000)),
            (PIDSI_LASTSAVE_DTM, filetime_value(133_643_667_597_550_000)),
        ]);
        let info = parse_summary_information(&stream).expect("must parse");
        assert_eq!(info.created.as_deref(), Some("2024-07-01T06:05:58.463Z"));
        assert_eq!(info.modified.as_deref(), Some("2024-07-02T04:05:59.755Z"));
    }

    #[test]
    fn should_not_panic_on_truncated_stream() {
        let short = vec![0u8; 10];
        assert_eq!(parse_summary_information(&short), None);
    }
}
