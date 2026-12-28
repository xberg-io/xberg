#[cfg(any(feature = "xml", feature = "office", feature = "hwpx"))]
use std::borrow::Cow;

#[cfg(any(feature = "xml", feature = "office"))]
/// Decode raw XML bytes to a UTF-8 string, honoring the `<?xml encoding=...?>`
/// declaration when present and falling back to charset detection otherwise.
/// Strips a leading BOM.
///
/// Returns whether any bytes were lost to a U+FFFD replacement (#395). This is the one
/// call site in the crate where that can happen under an *explicit* encoding rather
/// than only through `quality`'s chardetng detection: a declared `<?xml encoding=...?>`
/// that does not match the actual bytes decodes deterministically with errors in both
/// build configurations, so `decode_with_provenance` must be consulted for the declared
/// path too, not only the detection fallback.
pub(crate) fn decode_xml_to_utf8(content: &[u8]) -> (String, bool) {
    let prolog_len = content.len().min(256);
    let prolog = String::from_utf8_lossy(&content[..prolog_len]);
    let declared = prolog
        .split_once("encoding")
        .and_then(|(_, rest)| rest.split_once(['"', '\'']))
        .and_then(|(_, rest)| rest.split(['"', '\'']).next())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // `decode_with_provenance` honors a valid `declared` label the same way the previous
    // manual `encoding_rs::Encoding::for_label` check did, and falls through to
    // detection/lossy decoding for `None` or an unrecognized label -- so passing `declared`
    // through unconditionally reproduces the old branching without duplicating it here.
    //
    // One deliberate behaviour change under `quality`: the declared-label path now also
    // runs `fix_mojibake_internal`, which the old raw `encoding.decode()` call skipped.
    // That is what every other extractor already does with its decoded text, so XML was
    // the outlier; the alternative would be to keep XML uniquely un-repaired. ~keep
    let outcome = crate::utils::decode_with_provenance(content, declared);
    (
        crate::utils::strip_bom(&outcome.text).to_string(),
        outcome.replaced_characters,
    )
}

/// Convert an XML part of an office package to UTF-8 without a byte order mark.
///
/// ECMA-376 Part 2 allows a part to be UTF-8 or UTF-16. The byte order mark is dropped because
/// `quick_xml` skips it without counting it, which makes `buffer_position()` unusable as an offset
/// into the part. A transcoded part gets `UTF-8` as the encoding of its XML declaration. Bytes that
/// are not valid UTF-16 are returned unchanged, so the caller's UTF-8 check reports the part instead
/// of reading replacement characters as text.
#[cfg(any(feature = "office", feature = "excel", feature = "excel-wasm"))]
pub(crate) fn package_xml_to_utf8(mut bytes: Vec<u8>) -> Vec<u8> {
    let Some((encoding, bom_len)) = encoding_rs::Encoding::for_bom(&bytes) else {
        return bytes;
    };
    if encoding == encoding_rs::UTF_8 {
        bytes.drain(..bom_len);
        return bytes;
    }
    match encoding.decode_without_bom_handling_and_without_replacement(&bytes[bom_len..]) {
        Some(text) => declare_utf8(text.into_owned()).into_bytes(),
        None => bytes,
    }
}

/// Replace the encoding named by the XML declaration of `xml`, if it has both, with `UTF-8`.
#[cfg(any(feature = "office", feature = "excel", feature = "excel-wasm"))]
fn declare_utf8(mut xml: String) -> String {
    if let Some(value) = declared_encoding_range(&xml) {
        xml.replace_range(value, "UTF-8");
    }
    xml
}

#[cfg(any(feature = "office", feature = "excel", feature = "excel-wasm"))]
fn declared_encoding_range(xml: &str) -> Option<std::ops::Range<usize>> {
    if !xml
        .strip_prefix("<?xml")?
        .starts_with(|c: char| c.is_ascii_whitespace())
    {
        return None;
    }
    let declaration = &xml[..xml.find("?>")?];
    let name_end = declaration.find("encoding")? + "encoding".len();
    let open = name_end + declaration[name_end..].find(['"', '\''])?;
    let quote = char::from(declaration.as_bytes()[open]);
    let start = open + 1;
    Some(start..start + declaration[start..].find(quote)?)
}

/// Whether an office package member is an XML part or a relationships part.
#[cfg(any(feature = "office", feature = "excel", feature = "excel-wasm"))]
pub(crate) fn is_xml_part(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("xml") || extension.eq_ignore_ascii_case("rels"))
}

/// Read an XML part of an office package to a string, see [`package_xml_to_utf8`].
///
/// The caller bounds `part`; UTF-16 text grows by at most half when it becomes UTF-8.
#[cfg(feature = "office")]
pub(crate) fn read_package_xml(mut part: impl std::io::Read) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    part.read_to_end(&mut bytes)?;
    String::from_utf8(package_xml_to_utf8(bytes))
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

/// Borrows an XML tag name as a string.
///
/// quick-xml decodes names to `&str` at parse time, so this no longer decodes
/// anything; it stays as a `Cow` so the call sites that hold the result across a
/// borrow of the event keep working unchanged.
#[cfg(any(feature = "xml", feature = "office"))]
#[inline]
pub(crate) fn xml_tag_name(name: &str) -> Cow<'_, str> {
    Cow::Borrowed(name)
}

/// Streaming XML reader that restores pre-quick-xml-0.38 text semantics.
///
/// quick-xml 0.38 split text nodes at entity and character references, emitting
/// `Event::GeneralRef` between `Event::Text` fragments and delegating reference
/// resolution to the consumer (tafia/quick-xml#766). Consumers that only match
/// `Event::Text` silently drop the referenced characters (`&amp;` → nothing), and
/// trim-and-join accumulators corrupt spacing around the fragments. This wrapper
/// does for streaming reads what quick-xml's own serde deserializer does
/// internally: it coalesces each run of `Text`/`GeneralRef` events into a single
/// `Event::Text` with references resolved, so consumers see whole text nodes again.
///
/// Reader-level `trim_text` must stay off (the default) — trimming individual
/// fragments before coalescing would destroy the whitespace around references.
#[cfg(any(feature = "xml", feature = "office", feature = "hwpx"))]
pub(crate) struct EntityReader<'x> {
    reader: quick_xml::Reader<&'x [u8]>,
    pending: Option<quick_xml::events::Event<'x>>,
}

#[cfg(any(feature = "xml", feature = "office", feature = "hwpx"))]
// `from_str`, `config_mut`, and `buffer_position` are used only by some of the
// xml/office/docx extractor paths; in feature combos that enable one of `xml`/`office`
// but not the callers (e.g. the default `xberg-ffi` surface), they are unused. They are
// live in other builds, so allow the conditional dead code rather than misgate per method.
#[allow(dead_code)]
impl<'x> EntityReader<'x> {
    pub(crate) fn from_str(content: &'x str) -> Self {
        Self {
            reader: quick_xml::Reader::from_str(content),
            pending: None,
        }
    }

    pub(crate) fn from_bytes(content: &'x [u8]) -> Self {
        Self {
            reader: quick_xml::Reader::from_reader(content),
            pending: None,
        }
    }

    pub(crate) fn config_mut(&mut self) -> &mut quick_xml::reader::Config {
        self.reader.config_mut()
    }

    pub(crate) fn buffer_position(&self) -> u64 {
        self.reader.buffer_position()
    }

    /// Read the next event, merging consecutive `Text` / `GeneralRef` events into
    /// one owned `Event::Text` whose content has all references resolved.
    ///
    /// The returned `Event::Text` carries already-resolved content: read it raw
    /// (`as_ref()` / `decode()`). Never call `unescape()` on it — the content is
    /// no longer escaped, so a resolved `&` would be misparsed as a dangling
    /// entity reference.
    pub(crate) fn read_event(&mut self) -> quick_xml::Result<quick_xml::events::Event<'x>> {
        use quick_xml::events::{BytesText, Event};

        let first = match self.pending.take() {
            Some(event) => event,
            None => self.reader.read_event()?,
        };
        let mut text = match first {
            Event::Text(t) => std::borrow::Cow::Borrowed(t.as_ref()).into_owned(),
            Event::GeneralRef(r) => resolve_general_ref(&r),
            other => return Ok(other),
        };
        loop {
            match self.reader.read_event()? {
                Event::Text(t) => text.push_str(&std::borrow::Cow::Borrowed(t.as_ref())),
                Event::GeneralRef(r) => text.push_str(&resolve_general_ref(&r)),
                other => {
                    self.pending = Some(other);
                    break;
                }
            }
        }
        Ok(Event::Text(BytesText::from_escaped(text)))
    }
}

/// Resolve an XML general reference (entity or character reference) to its text.
///
/// Resolution is upstream's: [`BytesRef::resolve_char_ref`] for `&#...;` character
/// references and [`quick_xml::escape::resolve_predefined_entity`] for the five
/// XML predefined entities — the same building blocks quick-xml's own serde
/// deserializer resolves references with. On top of that, `&nbsp;` (an HTML
/// entity that real-world FB2/DocBook files use without declaring) resolves to
/// U+00A0, and undeclared DTD entities resolve to an empty string: extraction
/// is best-effort, so an unresolvable reference must not fail the document.
#[cfg(any(feature = "xml", feature = "office", feature = "hwpx"))]
pub(crate) fn resolve_general_ref(reference: &quick_xml::events::BytesRef<'_>) -> String {
    if let Ok(Some(ch)) = reference.resolve_char_ref() {
        return ch.to_string();
    }
    let name: Cow<str> = Cow::Borrowed(reference.as_ref());
    if let Some(resolved) = quick_xml::escape::resolve_predefined_entity(&name) {
        return resolved.to_string();
    }
    if name.as_ref() == "nbsp" {
        return "\u{00A0}".to_string();
    }
    String::new()
}

#[cfg(all(test, any(feature = "xml", feature = "office")))]
mod tests {
    use super::*;
    use quick_xml::events::{BytesRef, Event};

    fn resolve(name: &str) -> String {
        resolve_general_ref(&BytesRef::new(name))
    }

    #[cfg(feature = "office")]
    fn utf16le(xml: &str) -> Vec<u8> {
        format!("\u{FEFF}{xml}")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    #[cfg(feature = "office")]
    #[test]
    fn test_package_xml_to_utf8_declares_utf8_after_transcoding_utf16() {
        let part = utf16le(r#"<?xml version="1.0" encoding="UTF-16" standalone="yes"?><a b="UTF-16">é</a>"#);
        assert_eq!(
            package_xml_to_utf8(part),
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><a b="UTF-16">é</a>"#.as_bytes()
        );
        assert_eq!(
            package_xml_to_utf8(utf16le("<?xml version='1.0' encoding = 'utf-16le'?><a/>")),
            b"<?xml version='1.0' encoding = 'UTF-8'?><a/>"
        );
    }

    #[cfg(feature = "office")]
    #[test]
    fn test_package_xml_to_utf8_keeps_text_without_a_declared_encoding() {
        for xml in [
            r#"<a encoding="UTF-16"/>"#,
            r#"<?xml version="1.0"?><a encoding="UTF-16"/>"#,
            r#"<?xml-stylesheet encoding="UTF-16"?><a/>"#,
        ] {
            assert_eq!(package_xml_to_utf8(utf16le(xml)), xml.as_bytes());
        }
    }

    #[test]
    fn test_resolve_general_ref_predefined_entities() {
        assert_eq!(resolve("amp"), "&");
        assert_eq!(resolve("lt"), "<");
        assert_eq!(resolve("gt"), ">");
        assert_eq!(resolve("quot"), "\"");
        assert_eq!(resolve("apos"), "'");
        assert_eq!(resolve("nbsp"), "\u{00A0}");
    }

    #[test]
    fn test_resolve_general_ref_character_references() {
        assert_eq!(resolve("#8212"), "\u{2014}");
        assert_eq!(resolve("#x2014"), "\u{2014}");
        assert_eq!(resolve("#65"), "A");
    }

    #[test]
    fn test_resolve_general_ref_unknown_entity_is_empty() {
        assert_eq!(resolve("unknownentity"), "");
        assert_eq!(resolve("#xZZ"), "");
        assert_eq!(resolve("#1114112"), ""); // beyond char::MAX ~keep
    }

    /// The core contract: a text node split at references arrives as ONE Text
    /// event with the references resolved in place, spacing intact.
    #[test]
    fn test_entity_reader_coalesces_text_and_references() {
        let xml = "<root><a>Profits &amp; losses</a><b>5&gt;3</b><c/></root>";
        let mut reader = EntityReader::from_str(xml);
        let mut texts = Vec::new();
        loop {
            match reader.read_event().expect("valid XML") {
                Event::Text(t) => texts.push(t.as_ref().to_string()),
                Event::Eof => break,
                _ => {}
            }
        }
        assert_eq!(texts, vec!["Profits & losses", "5>3"]);
    }

    #[test]
    fn test_entity_reader_preserves_non_text_events() {
        let xml = "<root attr=\"v\">x&#65;y<child/></root>";
        let mut reader = EntityReader::from_str(xml);
        let mut summary = Vec::new();
        loop {
            match reader.read_event().expect("valid XML") {
                Event::Start(e) => summary.push(format!("start:{}", e.name().as_ref())),
                Event::Empty(e) => summary.push(format!("empty:{}", e.name().as_ref())),
                Event::End(e) => summary.push(format!("end:{}", e.name().as_ref())),
                Event::Text(t) => summary.push(format!("text:{}", t.as_ref())),
                Event::Eof => break,
                _ => {}
            }
        }
        assert_eq!(summary, vec!["start:root", "text:xAy", "empty:child", "end:root"]);
    }
}

/// Return the offset of the `>` that closes a `<!DOCTYPE` declaration.
///
/// `tail` starts just after `<!DOCTYPE`. An internal subset may hold a `>`
/// inside its brackets, so the scan tracks bracket depth and returns the first
/// `>` outside them. A declaration that never closes returns `None`.
pub(crate) fn doctype_end(tail: &str) -> Option<usize> {
    let mut bracket_depth: usize = 0;
    for (idx, ch) in tail.char_indices() {
        match ch {
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            '>' if bracket_depth == 0 => return Some(idx),
            _ => {}
        }
    }
    None
}

/// Return `xml` without its `<!DOCTYPE ...>` declaration.
///
/// A parser that rejects a DTD cannot read a document that carries one, and an
/// embedded formula object always does. Removing the declaration keeps the
/// rejection in place for the entities it exists to guard against.
#[cfg(any(feature = "xml", feature = "office"))]
pub(crate) fn strip_doctype(xml: &str) -> std::borrow::Cow<'_, str> {
    let Some(start) = xml.find("<!DOCTYPE") else {
        return std::borrow::Cow::Borrowed(xml);
    };
    let tail = &xml[start + "<!DOCTYPE".len()..];
    let Some(end) = doctype_end(tail) else {
        return std::borrow::Cow::Borrowed(xml);
    };
    let mut out = String::with_capacity(xml.len());
    out.push_str(&xml[..start]);
    out.push_str(&tail[end + 1..]);
    std::borrow::Cow::Owned(out)
}
