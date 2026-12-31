use crate::common::build_pdf_from_objects;
use std::{collections::BTreeMap, fmt::Write as _};
use xberg_native_pdf::PdfDocument;

// The five marked operands and advances come from the #5521 review reproducer.
fn extract(pieces: &[(&str, bool)], advance: f32, one_show: bool) -> String {
    let mut codes = BTreeMap::new();
    let mut stream = String::new();
    let mut x = 0.0;
    for &(text, marked) in pieces {
        let start = x;
        let mut last = x;
        let mut shows = String::new();
        for ch in text.chars() {
            if ch == '|' {
                assert!(!one_show);
                x += 0.3;
                continue;
            }
            let next = u8::try_from(codes.len() + 1).unwrap();
            let code = codes.entry(ch).or_insert(next);
            if one_show {
                write!(shows, "{code:02X}").unwrap();
            } else {
                write!(shows, "{:.4} 0 Td <{code:02X}> Tj ", x - last).unwrap();
            }
            last = x;
            x += advance;
        }
        let x_pt = 72.0 + 18.0 * start;
        if marked {
            stream.push_str("/ReversedChars BMC ");
        }
        write!(stream, "BT /F1 1 Tf 18 0 0 18 {x_pt:.4} 700 Tm ").unwrap();
        if one_show {
            write!(stream, "<{shows}> Tj ").unwrap();
        } else {
            stream.push_str(&shows);
        }
        stream.push_str("ET ");
        if marked {
            stream.push_str("EMC ");
        }
    }

    let mut map = format!(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /T def /CMapType 2 def\n\
         1 begincodespacerange <00> <FF> endcodespacerange\n{} beginbfchar\n",
        codes.len()
    );
    for (ch, code) in &codes {
        writeln!(map, "<{code:02X}> <{:04X}>", u32::from(*ch)).unwrap();
    }
    map.push_str("endbfchar endcmap CMapName currentdict /CMap defineresource pop end end");
    let widths = vec!["500"; codes.len()].join(" ");
    let bytes = build_pdf_from_objects(&[
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string()),
        (4, format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len())),
        (5, format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FirstChar 1 /LastChar {} /Widths [{widths}] /ToUnicode 6 0 R >>", codes.len())),
        (6, format!("<< /Length {} >>\nstream\n{map}\nendstream", map.len())),
    ]);
    PdfDocument::from_bytes(bytes)
        .unwrap()
        .extract_text(0)
        .unwrap()
        .trim()
        .to_owned()
}

#[test]
fn keeps_encoded_spaces_around_a_number() {
    let text = extract(&[("תיבב ", true), ("2009", false), (" תנשב", true)], 0.5, false);
    assert_eq!(text, "בשנת 2009 בבית");
}

#[test]
fn keeps_encoded_spaces_around_a_latin_word() {
    let text = extract(&[("םויה שדח ", true), ("office", false), (" ץבוק", true)], 0.5, false);
    assert_eq!(text, "קובץ office חדש היום");
}

#[test]
fn keeps_a_marked_date_in_drawn_component_order() {
    let text = extract(&[("ונשגפנ 12/05/2024 ךיראתב", true)], 0.5, false);
    assert!(text.split_whitespace().any(|word| word == "12/05/2024"), "{text:?}");
    assert!(!text.contains("2024/05/12"), "{text:?}");
}

#[test]
fn keeps_a_marked_phone_in_drawn_component_order() {
    let text = extract(&[("דרשמב 03-555-1234 ןופלט", true)], 0.5, false);
    assert!(text.split_whitespace().any(|word| word == "03-555-1234"), "{text:?}");
    assert!(!text.contains("1234-555-03"), "{text:?}");
}

#[test]
fn keeps_geometric_spaces_between_arabic_indic_numbers() {
    let text = extract(&[("١٢|٣٤|٥٦", true)], 0.5, false);
    assert_eq!(text, "١٢ ٣٤ ٥٦");
}

#[test]
fn keeps_letter_spaced_english_words_beside_marked_arabic() {
    let text = extract(
        &[("The title ", false), ("مكب ابحرم", true), (" was printed", false)],
        11.0 / 18.0,
        false,
    );
    assert!(text.starts_with("The title "), "{text:?}");
    assert!(text.ends_with(" was printed"), "{text:?}");
}

#[test]
fn one_unmarked_show_preserves_plain_latin_and_numeric_words() {
    let text = extract(&[("The title was printed on 12/05/2024", false)], 0.5, true);
    assert_eq!(text, "The title was printed on 12/05/2024");
}
