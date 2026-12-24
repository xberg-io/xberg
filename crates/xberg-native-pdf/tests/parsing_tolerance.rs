//! Parsing tolerance: an indirect `/Kids` array (ISO 32000-1 §7.3.10), literal-string escapes and
//! line ends (§7.3.4.2), NUL white space in hex strings (§7.2.2) and one bad dictionary entry.

use xberg_native_pdf::content::operators::Operator;
use xberg_native_pdf::content::parser::parse_content_stream;
use xberg_native_pdf::document::PdfDocument;
use xberg_native_pdf::object::{Object, ObjectRef};

/// A classic-xref PDF holding `objects` as `1 0 obj`, `2 0 obj`, ... with object 1 the catalog.
fn pdf(objects: &[&str]) -> Vec<u8> {
    let mut buf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(buf.len());
        buf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = buf.len();
    let size = offsets.len() + 1;
    buf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        buf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    buf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    buf
}

fn stream(content: &str) -> String {
    format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len())
}

fn page(contents: u32) -> String {
    format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {contents} 0 R /Resources << /Font << /F1 \
         << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>"
    )
}

#[test]
fn indirect_kids_array_keeps_the_page_tree_order() {
    let text = |t: &str| stream(&format!("BT /F1 12 Tf 72 700 Td ({t}) Tj ET"));
    let file = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids 9 0 R /Count 3 >>",
        &page(6),
        &page(7),
        &page(8),
        &text("third"),
        &text("second"),
        &text("first"),
        "[5 0 R 4 0 R 3 0 R]",
    ]);
    let doc = PdfDocument::from_bytes(file).unwrap();

    assert_eq!(doc.page_count().unwrap(), 3);
    for (index, expected) in ["first", "second", "third"].into_iter().enumerate() {
        let text = doc.extract_text(index).unwrap();
        assert!(text.contains(expected), "page {index}: {text:?}");
    }
}

fn load(body: &str) -> Object {
    let file = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [] /Count 0 >>",
        body,
    ]);
    PdfDocument::from_bytes(file)
        .unwrap()
        .load_object(ObjectRef::new(3, 0))
        .unwrap()
}

#[test]
fn literal_and_hex_strings_follow_the_spec() {
    for (source, expected) in [
        ("(a\\qb)", &b"aqb"[..]),
        // Raw CR bytes are kept: subset fonts write them as character codes (GH#1632). ~keep
        ("(a\rb)", b"a\rb"),
        ("(a\\\r\nb)", b"ab"),
        ("<41\x0042>", b"AB"),
    ] {
        assert_eq!(load(source).as_string(), Some(expected), "object parser: {source:?}");

        let operators = parse_content_stream(format!("BT {source} Tj ET").as_bytes()).unwrap();
        let shown = operators.iter().find_map(|op| match op {
            Operator::Tj { text } => Some(text.as_slice()),
            _ => None,
        });
        assert_eq!(shown, Some(expected), "content parser: {source:?}");
    }
}

#[test]
fn one_unparsable_dictionary_value_drops_only_that_entry() {
    let object = load("<< /A 1 /B } /P [s ] [ /PDF /Text ] /C (kept) /D << /E 2 >> >>");

    let dict = object
        .as_dict()
        .unwrap_or_else(|| panic!("expected a dictionary, got {object:?}"));
    assert_eq!(dict.get("A").and_then(Object::as_integer), Some(1));
    for dropped in ["B", "P", "PDF", "Text"] {
        assert!(!dict.contains_key(dropped), "{dropped}: {dict:?}");
    }
    assert_eq!(dict.get("C").and_then(Object::as_string), Some(&b"kept"[..]));
    assert!(dict.get("D").and_then(Object::as_dict).is_some());
}

#[test]
fn recovery_never_moves_an_entry_into_a_nested_dictionary() {
    let file = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [] /Count 0 >>",
        "<< /Inner << /Bad [s >> /Keep 2 >>",
    ]);
    let loaded = PdfDocument::from_bytes(file).unwrap().load_object(ObjectRef::new(3, 0));

    let moved = loaded.ok().is_some_and(|object| {
        object
            .as_dict()
            .and_then(|dict| dict.get("Inner"))
            .and_then(Object::as_dict)
            .is_some_and(|inner| inner.contains_key("Keep"))
    });
    assert!(!moved);
}

#[test]
fn recovery_stops_at_a_bracket_that_closes_an_enclosing_array() {
    let file = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [] /Count 0 >>",
        "[<< /Bad ] /Outside 2 >>]",
    ]);
    let loaded = PdfDocument::from_bytes(file).unwrap().load_object(ObjectRef::new(3, 0));

    let moved = loaded.ok().is_some_and(|object| {
        object.as_array().is_some_and(|items| {
            items
                .iter()
                .filter_map(Object::as_dict)
                .any(|dict| dict.contains_key("Outside"))
        })
    });
    assert!(!moved);
}

#[test]
fn recovery_skips_a_commented_delimiter_with_its_comment() {
    let object = load("<< /A 1 /B % >>\n} /C 2 >>");
    let dict = object.as_dict().unwrap();

    assert_eq!(dict.get("C"), Some(&Object::Integer(2)));
}

#[test]
fn a_shared_indirect_kids_array_is_walked_once() {
    const NODES: usize = 3000;
    const ENTRIES: usize = 100_000;
    let nodes: String = (0..NODES).map(|n| format!("{} 0 R ", n + 7)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [3 0 R {nodes}] /Count {} >>", NODES + 1),
        page(4),
        stream("BT /F1 12 Tf 72 700 Td (only page) Tj ET"),
        format!("[{}]", "99999 0 R ".repeat(ENTRIES)),
        "null".to_string(),
    ];
    objects.extend((0..NODES).map(|_| "<< /Type /Pages /Parent 2 0 R /Kids 5 0 R /Count 1 >>".to_string()));
    let file = pdf(&objects.iter().map(String::as_str).collect::<Vec<_>>());

    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let doc = PdfDocument::from_bytes(file).unwrap();
        let count = doc.page_count().unwrap();
        // Only the first of the declared pages exists, so the others fail. ~keep
        let texts: Vec<String> = (0..count).filter_map(|index| doc.extract_text(index).ok()).collect();
        sender.send(texts).unwrap();
    });
    let texts = receiver
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("the shared array was walked once for each node that names it");

    assert!(
        texts.first().is_some_and(|text| text.contains("only page")),
        "{texts:?}"
    );
}

#[test]
fn a_damaged_page_critical_value_keeps_the_object_corrupt() {
    for key in ["Contents", "DecodeParms", "Filter", "Kids", "Resources"] {
        let file = pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [] /Count 0 >>",
            &format!("<< /Type /Page /{key} }} /Rotate 90 >>"),
        ]);

        let loaded = PdfDocument::from_bytes(file).unwrap().load_object(ObjectRef::new(3, 0));

        assert!(
            loaded.as_ref().map_or(true, |object| object.as_dict().is_none()),
            "{key}: {loaded:?}"
        );
    }
}
