//! Regressions for #5046 in the native PDF layer: coalescing per-glyph vertical
//! runs must keep each glyph's MCID for tagged structure order and ActualText,
//! and the page character list must place each glyph down its column.

use xberg_native_pdf::{PdfDocument, ReadingOrder};

const CMAP: &str = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
    1 begincodespacerange <0000> <FFFF> endcodespacerange \
    1 beginbfrange <0041> <0080> <4E00> endbfrange endcmap end end";

/// Build the vertical-font test page. `tagged` adds a table structure tree that
/// ranks the six per-glyph MCIDs B-column first and puts `/ActualText` on the
/// last glyph's MCID 2.
fn build_pdf(content: &str, tagged: bool) -> Vec<u8> {
    let catalog = if tagged {
        "<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 8 0 R >>"
    } else {
        "<< /Type /Catalog /Pages 2 0 R >>"
    };
    let mut objects = vec![
        catalog.to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /StructParents 0 /Resources << /Font << /F1 6 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!("<< /Length {} >>\nstream\n{CMAP}\nendstream", CMAP.len()),
        "<< /Type /Font /Subtype /Type0 /BaseFont /Vert /Encoding /Identity-V \
         /DescendantFonts [7 0 R] /ToUnicode 5 0 R >>"
            .to_string(),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Vert /DW 1000 \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>"
            .to_string(),
    ];
    if tagged {
        objects.extend([
            "<< /Type /StructTreeRoot /K [9 0 R] >>".to_string(),
            "<< /Type /StructElem /S /Table /P 8 0 R /K [10 0 R] >>".to_string(),
            "<< /Type /StructElem /S /TR /P 9 0 R /K [11 0 R 12 0 R 13 0 R 14 0 R 15 0 R 16 0 R] >>".to_string(),
            "<< /Type /StructElem /S /TD /P 10 0 R /Pg 3 0 R /K 3 >>".to_string(),
            "<< /Type /StructElem /S /TD /P 10 0 R /Pg 3 0 R /K 4 >>".to_string(),
            "<< /Type /StructElem /S /TD /P 10 0 R /Pg 3 0 R /K 5 >>".to_string(),
            "<< /Type /StructElem /S /TD /P 10 0 R /Pg 3 0 R /K 0 >>".to_string(),
            "<< /Type /StructElem /S /TD /P 10 0 R /Pg 3 0 R /K 1 >>".to_string(),
            "<< /Type /StructElem /S /TD /P 10 0 R /Pg 3 0 R /ActualText (REPLACED) /K 2 >>".to_string(),
        ]);
    }
    let mut data = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (number, body) in objects.iter().enumerate() {
        offsets.push(data.len());
        data.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", number + 1).as_bytes());
    }
    let start = data.len();
    data.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        data.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    data.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    data
}

fn single_glyph_content() -> String {
    let mut content = String::new();
    for column in 0..2 {
        for row in 0..3 {
            let code = 0x41 + 6 * column + row;
            content.push_str(&format!(
                "BT /F1 14 Tf {:.1} {:.0} Td <{code:04X}> Tj ET\n",
                560.0 - 22.4 * column as f32,
                700.0 - 14.0 * row as f32
            ));
        }
    }
    content
}

fn whole_column_content() -> String {
    let mut content = String::new();
    for column in 0..2 {
        let codes: String = (0..3).map(|row| format!("{:04X}", 0x41 + 6 * column + row)).collect();
        content.push_str(&format!(
            "BT /F1 14 Tf {:.1} 700 Td <{codes}> Tj ET\n",
            560.0 - 22.4 * column as f32
        ));
    }
    content
}

fn tagged_content() -> String {
    let mut content = String::new();
    for (column, x) in [(0usize, 560.0_f32), (1, 537.6)] {
        for row in 0..3 {
            let code = 0x41 + 3 * column + row;
            let mcid = (3 * column + row) as u32;
            content.push_str(&format!(
                "/TD << /MCID {mcid} >> BDC BT /F1 14 Tf 1 0 0 1 {x} {:.0} Tm <{code:04X}> Tj ET EMC\n",
                700.0 - 14.0 * row as f32
            ));
        }
    }
    content
}

#[test]
fn page_chars_place_vertical_glyphs_down_their_columns() {
    let doc = PdfDocument::from_bytes(build_pdf(&single_glyph_content(), false)).expect("parse single-glyph PDF");
    let page = doc
        .extract_page_text_with_options(0, ReadingOrder::TopToBottom)
        .expect("page text");
    let chars: Vec<_> = page.chars.iter().filter(|c| !c.char.is_whitespace()).collect();
    let expected = [
        ('一', 560.0_f32, 686.0_f32),
        ('丁', 560.0, 672.0),
        ('丂', 560.0, 658.0),
        ('丆', 537.6, 686.0),
        ('万', 537.6, 672.0),
        ('丈', 537.6, 658.0),
    ];
    assert_eq!(chars.len(), expected.len());
    for (char, (expected_char, x, y)) in chars.iter().zip(expected) {
        assert_eq!(char.char, expected_char);
        assert!((char.bbox.x - x).abs() < 0.01, "x of {expected_char}: {:?}", char.bbox);
        assert!((char.bbox.y - y).abs() < 0.01, "y of {expected_char}: {:?}", char.bbox);
        assert!(
            (char.bbox.width - 14.0).abs() < 0.01,
            "width of {expected_char}: {:?}",
            char.bbox
        );
        assert!(
            (char.bbox.height - 14.0).abs() < 0.01,
            "height of {expected_char}: {:?}",
            char.bbox
        );
        assert_eq!(char.origin_x, char.bbox.x);
        assert_eq!(char.origin_y, char.bbox.y);
    }

    let whole = PdfDocument::from_bytes(build_pdf(&whole_column_content(), false)).expect("parse column PDF");
    let whole_chars: Vec<_> = whole
        .extract_page_text_with_options(0, ReadingOrder::TopToBottom)
        .expect("column page text")
        .chars
        .into_iter()
        .filter(|c| !c.char.is_whitespace())
        .map(|c| (c.char, c.bbox))
        .collect();
    let single_chars: Vec<_> = chars.iter().map(|c| (c.char, c.bbox)).collect();
    assert_eq!(
        single_chars, whole_chars,
        "single-glyph and whole-column chars must match"
    );
}

#[test]
fn coalesced_vertical_glyphs_keep_per_glyph_mcids_for_structure_order_and_actualtext() {
    let doc = PdfDocument::from_bytes(build_pdf(&tagged_content(), true)).expect("parse tagged PDF");
    let page = doc
        .extract_page_text_with_options(0, ReadingOrder::Structure)
        .expect("structured page text");
    let spans: Vec<_> = page
        .spans
        .iter()
        .filter(|span| !span.text.trim().is_empty())
        .map(|span| (span.text.trim(), span.mcid))
        .collect();
    assert_eq!(
        spans,
        vec![
            ("七", Some(3)),
            ("丄", Some(4)),
            ("丅", Some(5)),
            ("一", Some(0)),
            ("丁", Some(1)),
            ("REPLACED", Some(2)),
        ],
        "each glyph must keep its MCID for structure ranking and ActualText"
    );
}

#[test]
fn vertical_tj_offset_space_chars_match_their_span() {
    let content = "BT /F1 14 Tf 560 700 Td [<0041> -300 <0042>] TJ ET\n";
    let doc = PdfDocument::from_bytes(build_pdf(content, false)).expect("parse vertical TJ PDF");
    let page = doc
        .extract_page_text_with_options(0, ReadingOrder::TopToBottom)
        .expect("page text");
    let space_span = page
        .spans
        .iter()
        .find(|span| span.text.trim().is_empty())
        .expect("TJ offset must emit a synthetic space span");
    assert!(
        space_span.bbox.height < space_span.font_size,
        "vertical synthetic space is only its vertical advance high: {:?}",
        space_span.bbox
    );
    let space_char = page
        .chars
        .iter()
        .find(|c| c.char.is_whitespace())
        .expect("synthetic space span must produce a whitespace char");
    assert!(
        (space_char.bbox.y - space_span.bbox.y).abs() < 0.01
            && (space_char.bbox.height - space_span.bbox.height).abs() < 0.01,
        "space char {:?} must match its span {:?}",
        space_char.bbox,
        space_span.bbox
    );
    for span in &page.spans {
        let chars: Vec<_> = span.to_chars();
        for char_box in &chars {
            assert!(
                char_box.bbox.y >= span.bbox.y - 0.01
                    && char_box.bbox.y + char_box.bbox.height <= span.bbox.y + span.bbox.height + 0.01,
                "char {:?} of span {:?} escapes span {:?}",
                char_box.bbox,
                span.text,
                span.bbox
            );
        }
    }
}
