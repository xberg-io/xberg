//! PDF object serialization.
//!
//! A byte string that is not pure printable ASCII is written as a hexadecimal
//! string `<…>` (ISO 32000-1:2008 §7.3.4.3); printable strings keep the literal
//! form (§7.3.4.2) with the three mandatory escapes.

use crate::object::Object;

/// Whether `s` is safe to emit as a PDF literal string: every byte is
/// printable ASCII (`0x20..=0x7E`). Control bytes / high bytes force the
/// hexadecimal form so the output cannot be malformed or grep-recovered.
fn is_literal_safe(s: &[u8]) -> bool {
    s.iter().all(|&b| (0x20..=0x7E).contains(&b))
}

/// Append `s` as a PDF string object. Printable ASCII ⇒ literal `(…)`
/// with `\`, `(`, `)` escaped (ISO 32000-1 §7.3.4.2); anything else ⇒
/// hexadecimal `<…>` (§7.3.4.3) — binary-safe, never malformed.
pub(crate) fn write_pdf_string(output: &mut Vec<u8>, s: &[u8]) {
    if is_literal_safe(s) {
        output.push(b'(');
        for &byte in s {
            if matches!(byte, b'(' | b')' | b'\\') {
                output.push(b'\\');
            }
            output.push(byte);
        }
        output.push(b')');
    } else {
        output.push(b'<');
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        for &byte in s {
            output.push(HEX[(byte >> 4) as usize]);
            output.push(HEX[(byte & 0x0F) as usize]);
        }
        output.push(b'>');
    }
}

/// Write a name object, escaping the bytes a PDF name cannot hold literally as `#XX`
/// (ISO 32000-1:2008 7.3.5). The lexer decodes those escapes, so a name read from a source file
/// can hold spaces and delimiters.
fn write_name(output: &mut Vec<u8>, name: &str) {
    output.push(b'/');
    for &byte in name.as_bytes() {
        if byte.is_ascii_graphic() && !b"#()<>[]{}/%".contains(&byte) {
            output.push(byte);
        } else {
            output.extend_from_slice(format!("#{byte:02X}").as_bytes());
        }
    }
}

/// Serialize a PDF [`Object`] to bytes. Strings go through
/// [`write_pdf_string`] (binary-safe); every other variant is emitted as
/// before.
pub(crate) fn serialize_object(output: &mut Vec<u8>, obj: &Object) {
    match obj {
        Object::Null => output.extend_from_slice(b"null"),
        Object::Boolean(b) => {
            output.extend_from_slice(if *b { b"true" } else { b"false" });
        }
        Object::Integer(i) => output.extend_from_slice(format!("{}", i).as_bytes()),
        Object::Real(r) => output.extend_from_slice(format!("{:.6}", r).as_bytes()),
        Object::Name(n) => write_name(output, n),
        Object::String(s) => write_pdf_string(output, s),
        Object::Array(arr) => {
            output.push(b'[');
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    output.push(b' ');
                }
                serialize_object(output, item);
            }
            output.push(b']');
        }
        Object::Dictionary(dict) => {
            output.extend_from_slice(b"<<");
            // Sort keys for deterministic output. `Object::Dictionary` is a
            // `HashMap`, so iterating it directly emits the entries in the
            // per-process-randomized order and the written PDF's bytes differ
            // between runs of the same binary on the same input. Unlike a
            // tie-break this is unconditional: any dictionary with two or more
            // keys reorders. Same fix as `writer::ObjectSerializer`, which
            // already sorts for this reason. ~keep
            let mut keys: Vec<_> = dict.keys().collect();
            keys.sort();
            for key in keys {
                if let Some(value) = dict.get(key) {
                    write_name(output, key);
                    output.extend_from_slice(b" ");
                    serialize_object(output, value);
                }
            }
            output.extend_from_slice(b">>");
        }
        Object::Stream { .. } => {
            // Streams are complex; inline serialization is a placeholder
            // (matches the prior editor behavior — not a real string). ~keep
            output.extend_from_slice(b"(stream)");
        }
        Object::Reference(obj_ref) => {
            output.extend_from_slice(format!("{} {} R", obj_ref.id, obj_ref.generation).as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::Object;

    fn s(v: &[u8]) -> String {
        String::from_utf8(v.to_vec()).unwrap()
    }

    #[test]
    fn names_with_spaces_delimiters_and_hashes_are_escaped() {
        let mut dict = std::collections::HashMap::new();
        dict.insert("F 1".to_string(), Object::Name("a#/(b)".to_string()));
        let mut out = Vec::new();
        serialize_object(&mut out, &Object::Dictionary(dict));
        assert_eq!(s(&out), "<</F#201 /a#23#2F#28b#29>>");
    }

    #[test]
    fn printable_string_is_literal_with_three_escapes() {
        let mut out = Vec::new();
        write_pdf_string(&mut out, b"Hello (World) \\ test");
        // ( ) \ escaped; everything else verbatim, literal form. ~keep
        assert_eq!(s(&out), "(Hello \\(World\\) \\\\ test)");
    }

    #[test]
    fn binary_string_is_hexadecimal() {
        let mut out = Vec::new();
        // contains a NUL and a high byte ⇒ not literal-safe. ~keep
        write_pdf_string(&mut out, &[0x00, 0xFF, b'A']);
        assert_eq!(s(&out), "<00FF41>");
    }

    #[test]
    fn control_bytes_force_hex_no_malformed_literal() {
        // A newline inside a literal could split the string for a lenient
        // parser and leave the secret grep-recoverable; hex form is safe. ~keep
        let mut out = Vec::new();
        write_pdf_string(&mut out, b"sec\nret");
        assert_eq!(s(&out), "<7365630A726574>");
    }

    #[test]
    fn empty_string_is_empty_literal() {
        let mut out = Vec::new();
        write_pdf_string(&mut out, b"");
        assert_eq!(s(&out), "()");
    }

    #[test]
    fn object_string_is_binary_safe() {
        let mut out = Vec::new();
        serialize_object(&mut out, &Object::String(vec![0x80]));
        assert_eq!(s(&out), "<80>");
        out.clear();
        serialize_object(&mut out, &Object::String(b"ok".to_vec()));
        assert_eq!(s(&out), "(ok)");
    }

    /// A dictionary with several keys must serialize in sorted key order every
    /// run. `Object::Dictionary` is a `HashMap`, so emitting its entries in
    /// iteration order put the written PDF's bytes at the mercy of the
    /// per-process hash seed — this assertion failed on most runs before the
    /// keys were sorted. Unlike a tie-break the defect is unconditional: two
    /// or more keys is enough.
    #[test]
    fn dictionary_serializes_in_sorted_key_order() {
        let mut dict = std::collections::HashMap::new();
        dict.insert("Zebra".to_string(), Object::Integer(3));
        dict.insert("Alpha".to_string(), Object::Integer(1));
        dict.insert("Middle".to_string(), Object::Integer(2));
        let mut out = Vec::new();
        serialize_object(&mut out, &Object::Dictionary(dict));
        assert_eq!(s(&out), "<</Alpha 1/Middle 2/Zebra 3>>");
    }

    /// A single-key dictionary is unaffected by the sort — the ordinary case
    /// must serialize exactly as before.
    #[test]
    fn single_key_dictionary_is_unaffected_by_sorting() {
        let mut dict = std::collections::HashMap::new();
        dict.insert("Only".to_string(), Object::Name("Value".to_string()));
        let mut out = Vec::new();
        serialize_object(&mut out, &Object::Dictionary(dict));
        assert_eq!(s(&out), "<</Only /Value>>");
    }
}
