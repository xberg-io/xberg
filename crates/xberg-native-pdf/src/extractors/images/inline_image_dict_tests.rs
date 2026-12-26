use super::*;
use crate::object::Object;
use std::collections::HashMap;

fn dict(pairs: &[(&str, Object)]) -> HashMap<String, Object> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

/// The decoder requires `/Subtype`, and an inline image never carries one
/// (§8.9.7 - it is implied by `BI`). Without this every inline image was
/// rejected with "XObject missing /Subtype" and silently dropped.
#[test]
fn supplies_the_implied_image_subtype() {
    let out = expand_inline_image_dict(dict(&[("W", Object::Integer(26)), ("H", Object::Integer(1))]));
    assert_eq!(out.get("Subtype"), Some(&Object::Name("Image".to_string())));
    assert_eq!(out.get("Width"), Some(&Object::Integer(26)));
    assert_eq!(out.get("Height"), Some(&Object::Integer(1)));
}

/// §8.9.7 Table 92: inline images abbreviate the VALUES too. Expanding only
/// the keys left the decoder looking at a colour space named "RGB".
#[test]
fn expands_abbreviated_colour_space_and_filter_values() {
    let out = expand_inline_image_dict(dict(&[
        ("CS", Object::Name("RGB".to_string())),
        ("F", Object::Name("Fl".to_string())),
    ]));
    assert_eq!(out.get("ColorSpace"), Some(&Object::Name("DeviceRGB".to_string())));
    assert_eq!(out.get("Filter"), Some(&Object::Name("FlateDecode".to_string())));
}

#[test]
fn expands_every_table_92_abbreviation() {
    for (abbr, full) in [
        ("G", "DeviceGray"),
        ("RGB", "DeviceRGB"),
        ("CMYK", "DeviceCMYK"),
        ("I", "Indexed"),
    ] {
        let out = expand_inline_image_dict(dict(&[("CS", Object::Name(abbr.to_string()))]));
        assert_eq!(
            out.get("ColorSpace"),
            Some(&Object::Name(full.to_string())),
            "colour space /{abbr}"
        );
    }
    for (abbr, full) in [
        ("AHx", "ASCIIHexDecode"),
        ("A85", "ASCII85Decode"),
        ("LZW", "LZWDecode"),
        ("Fl", "FlateDecode"),
        ("RL", "RunLengthDecode"),
        ("CCF", "CCITTFaxDecode"),
        ("DCT", "DCTDecode"),
    ] {
        let out = expand_inline_image_dict(dict(&[("F", Object::Name(abbr.to_string()))]));
        assert_eq!(
            out.get("Filter"),
            Some(&Object::Name(full.to_string())),
            "filter /{abbr}"
        );
    }
}

/// A filter CHAIN, and an indexed space whose base name is itself abbreviated.
#[test]
fn expands_abbreviations_inside_arrays() {
    let out = expand_inline_image_dict(dict(&[
        (
            "F",
            Object::Array(vec![Object::Name("A85".to_string()), Object::Name("Fl".to_string())]),
        ),
        (
            "CS",
            Object::Array(vec![
                Object::Name("I".to_string()),
                Object::Name("RGB".to_string()),
                Object::Integer(255),
            ]),
        ),
    ]));
    assert_eq!(
        out.get("Filter"),
        Some(&Object::Array(vec![
            Object::Name("ASCII85Decode".to_string()),
            Object::Name("FlateDecode".to_string()),
        ]))
    );
    assert_eq!(
        out.get("ColorSpace"),
        Some(&Object::Array(vec![
            Object::Name("Indexed".to_string()),
            Object::Name("DeviceRGB".to_string()),
            Object::Integer(255),
        ]))
    );
}

/// A name we do not recognise (a `/Resources /ColorSpace` entry like `/CS0`,
/// or an already-full name) must pass through untouched.
#[test]
fn leaves_unabbreviated_and_named_spaces_alone() {
    let out = expand_inline_image_dict(dict(&[("CS", Object::Name("CS0".to_string()))]));
    assert_eq!(out.get("ColorSpace"), Some(&Object::Name("CS0".to_string())));
    let out = expand_inline_image_dict(dict(&[("CS", Object::Name("DeviceGray".to_string()))]));
    assert_eq!(out.get("ColorSpace"), Some(&Object::Name("DeviceGray".to_string())));
}

/// Both forms of one key in the same dictionary (the pdf-association
/// duplicate-key fixture does this for /F//Filter, /W//Width, /DP//
/// DecodeParms): the abbreviated form must win, and deterministically —
/// before, the winner was HashMap iteration order, a fresh hash seed per
/// process, and the fixture's image count flapped between runs.
#[test]
fn abbreviated_key_beats_its_full_twin() {
    let out = expand_inline_image_dict(dict(&[
        ("F", Object::Name("AHx".to_string())),
        ("Filter", Object::Name("A85".to_string())),
        ("W", Object::Integer(20)),
        ("Width", Object::Integer(999)),
        ("DP", Object::Null),
        ("DecodeParms", Object::Integer(15)),
    ]));
    assert_eq!(out.get("Filter"), Some(&Object::Name("ASCIIHexDecode".to_string())));
    assert_eq!(out.get("Width"), Some(&Object::Integer(20)));
    assert_eq!(out.get("DecodeParms"), Some(&Object::Null));
}
