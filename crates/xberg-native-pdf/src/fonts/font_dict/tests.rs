use super::*;

// ------------------------------------------------------------------
// `capture_warnings` installs a minimal in-process `tracing::Subscriber`
// that records event messages, scoped only to the closure passed to it.
// Mirrors `RecordingSubscriber` in `src/fonts/cmap.rs`; duplicated here
// rather than shared because that one is private to cmap.rs's own test
// module and this change may only touch this file. ~keep
// ------------------------------------------------------------------

#[derive(Clone, Default)]
struct RecordingSubscriber {
    messages: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

#[derive(Default)]
struct MessageVisitor(Vec<String>);

impl tracing::field::Visit for MessageVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push(format!("{}={value:?}", field.name()));
    }
}

impl tracing::Subscriber for RecordingSubscriber {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        if *event.metadata().level() != tracing::Level::WARN {
            return;
        }
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        if let Ok(mut messages) = self.messages.lock() {
            messages.push(visitor.0.join(" "));
        }
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

/// Run `f` under a subscriber that records every tracing event message,
/// returning them in emission order.
fn capture_warnings<F: FnOnce()>(f: F) -> Vec<String> {
    let subscriber = RecordingSubscriber::default();
    let messages = std::sync::Arc::clone(&subscriber.messages);
    tracing::subscriber::with_default(subscriber, f);
    messages.lock().map(|guard| guard.clone()).unwrap_or_default()
}

fn weight_of(base_font: &str, stem_v: f32) -> FontWeight {
    make_font(|f| {
        f.base_font = base_font.to_string();
        f.stem_v = Some(stem_v);
    })
    .get_font_weight()
}

fn make_font(overrides: impl FnOnce(&mut FontInfo)) -> FontInfo {
    let mut f = FontInfo {
        base_font: "TestFont".to_string(),
        subtype: "Type1".to_string(),
        encoding: Encoding::Standard("WinAnsiEncoding".to_string()),
        to_unicode: None,
        font_weight: None,
        flags: None,
        stem_v: None,
        ascent: 0.95,
        descent: -0.35,
        embedded_font_data: None,
        truetype_cmap: std::sync::OnceLock::new(),
        embedded_glyph_names: std::sync::OnceLock::new(),
        is_truetype_font: false,
        widths: None,
        first_char: None,
        last_char: None,
        font_matrix_a: 0.001,
        default_width: 500.0,
        cid_to_gid_map: None,
        cid_system_info: None,
        cid_font_type: None,
        cid_widths: None,
        cid_default_width: 1000.0,
        has_explicit_dw: false,
        cff_gid_map: None,
        cff_cid_to_gid: None,
        multi_char_map: HashMap::new(),
        byte_to_char_table: std::sync::OnceLock::new(),
        type0_unicode_memo: std::sync::Arc::new(std::sync::RwLock::new(std::collections::HashMap::new())),
        byte_to_width_table: std::sync::OnceLock::new(),
        weight_memo: std::sync::OnceLock::new(),
        italic_memo: std::sync::OnceLock::new(),
        std14_memo: std::sync::OnceLock::new(),
        diff_glyph_names: std::collections::HashMap::new(),
        wmode: 0,
        cid_vertical_metrics: None,
        cid_default_vertical_metrics: VerticalMetrics::SPEC_DEFAULT,
        cjk_substitution: None,
        has_explicit_base_encoding: false,
        embedded_cid_map: None,
    };
    overrides(&mut f);
    f
}

/// Build a minimal ToUnicode CMap stream that maps codes 0x0041–0x005A
/// (hex 2-byte keys) to U+0041–U+005A (A–Z).
fn make_tounicode_az() -> Vec<u8> {
    let stream = concat!(
        "/CIDInit /ProcSet findresource begin\n",
        "12 dict begin\n",
        "begincmap\n",
        "/CIDSystemInfo 3 dict dup begin\n",
        "  /Registry (Adobe) def\n",
        "  /Ordering (UCS) def\n",
        "  /Supplement 0 def\n",
        "end def\n",
        "/CMapName /Adobe-Identity-UCS def\n",
        "/CMapType 2 def\n",
        "1 begincodespacerange\n",
        "<0000> <FFFF>\n",
        "endcodespacerange\n",
        "26 beginbfchar\n",
        "<0041> <0041>\n",
        "<0042> <0042>\n",
        "<0043> <0043>\n",
        "<0044> <0044>\n",
        "<0045> <0045>\n",
        "<0046> <0046>\n",
        "<0047> <0047>\n",
        "<0048> <0048>\n",
        "<0049> <0049>\n",
        "<004A> <004A>\n",
        "<004B> <004B>\n",
        "<004C> <004C>\n",
        "<004D> <004D>\n",
        "<004E> <004E>\n",
        "<004F> <004F>\n",
        "<0050> <0050>\n",
        "<0051> <0051>\n",
        "<0052> <0052>\n",
        "<0053> <0053>\n",
        "<0054> <0054>\n",
        "<0055> <0055>\n",
        "<0056> <0056>\n",
        "<0057> <0057>\n",
        "<0058> <0058>\n",
        "<0059> <0059>\n",
        "<005A> <005A>\n",
        "endbfchar\n",
        "endcmap\n",
        "CMapName currentdict /CMap defineresource pop\n",
        "end\n",
        "end\n",
    );
    stream.as_bytes().to_vec()
}

/// Build a minimal ToUnicode CMap that maps code 0x0001 to U+0007 (BEL).
fn make_tounicode_bel() -> Vec<u8> {
    let stream = concat!(
        "/CIDInit /ProcSet findresource begin\n",
        "12 dict begin\n",
        "begincmap\n",
        "/CIDSystemInfo 3 dict dup begin\n",
        "  /Registry (Adobe) def\n",
        "  /Ordering (UCS) def\n",
        "  /Supplement 0 def\n",
        "end def\n",
        "/CMapName /Test-BEL def\n",
        "/CMapType 2 def\n",
        "1 begincodespacerange\n",
        "<0000> <FFFF>\n",
        "endcodespacerange\n",
        "1 beginbfchar\n",
        "<0001> <0007>\n",
        "endbfchar\n",
        "endcmap\n",
        "CMapName currentdict /CMap defineresource pop\n",
        "end\n",
        "end\n",
    );
    stream.as_bytes().to_vec()
}

/// Construct a minimal Type0 FontInfo with the given ToUnicode stream and CIDSystemInfo.
fn make_type0_font(
    to_unicode_stream: Option<Vec<u8>>,
    encoding_name: &str,
    cid_system_info: Option<CIDSystemInfo>,
) -> FontInfo {
    FontInfo {
        base_font: "TestType0Font".to_string(),
        subtype: "Type0".to_string(),
        // Mirror the real parser (`parse_encoding`): a `/Identity-H` or
        // `/Identity-V` encoding name resolves to `Encoding::Identity`, not
        // `Encoding::Standard("Identity-H")` — production never produces the
        // latter for an Identity name, so tests must not either. ~keep
        encoding: match encoding_name {
            "Identity-H" | "Identity-V" => Encoding::Identity,
            name => Encoding::Standard(name.to_string()),
        },
        to_unicode: to_unicode_stream.map(LazyCMap::new),
        font_weight: None,
        flags: None,
        stem_v: None,
        ascent: 0.95,
        descent: -0.35,
        embedded_font_data: None,
        truetype_cmap: std::sync::OnceLock::new(),
        embedded_glyph_names: std::sync::OnceLock::new(),
        is_truetype_font: false,
        widths: None,
        first_char: None,
        last_char: None,
        font_matrix_a: 0.001,
        default_width: 1000.0,
        cid_to_gid_map: None,
        cid_system_info,
        cid_font_type: None,
        cid_widths: None,
        cid_default_width: 1000.0,
        has_explicit_dw: false,
        cff_gid_map: None,
        cff_cid_to_gid: None,
        multi_char_map: HashMap::new(),
        byte_to_char_table: std::sync::OnceLock::new(),
        type0_unicode_memo: std::sync::Arc::new(std::sync::RwLock::new(std::collections::HashMap::new())),
        byte_to_width_table: std::sync::OnceLock::new(),
        weight_memo: std::sync::OnceLock::new(),
        italic_memo: std::sync::OnceLock::new(),
        std14_memo: std::sync::OnceLock::new(),
        diff_glyph_names: std::collections::HashMap::new(),
        wmode: 0,
        cid_vertical_metrics: None,
        cid_default_vertical_metrics: VerticalMetrics::SPEC_DEFAULT,
        cjk_substitution: None,
        has_explicit_base_encoding: false,
        embedded_cid_map: None,
    }
}

/// A ToUnicode CMap that maps only code 0x0041 → U+005A ('Z'); every other
/// code is absent.
fn make_tounicode_single_z() -> Vec<u8> {
    concat!(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n",
        "/CIDSystemInfo 3 dict dup begin\n",
        "  /Registry (Adobe) def\n  /Ordering (UCS) def\n  /Supplement 0 def\nend def\n",
        "/CMapName /Test-Z def\n/CMapType 2 def\n",
        "1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
        "1 beginbfchar\n<0041> <005A>\nendbfchar\n",
        "endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n",
    )
    .as_bytes()
    .to_vec()
}

/// A structurally-valid `/ToUnicode` CMap with zero `bfchar`/`bfrange` entries:
/// present but maps nothing. Must count as *absent*.
fn make_tounicode_empty() -> Vec<u8> {
    concat!(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n",
        "/CIDSystemInfo 3 dict dup begin\n",
        "  /Registry (Adobe) def\n  /Ordering (UCS) def\n  /Supplement 0 def\nend def\n",
        "/CMapName /Test-Empty def\n/CMapType 2 def\n",
        "1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
        "endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n",
    )
    .as_bytes()
    .to_vec()
}

/// A minimal in-memory PDF so `parse_encoding` (which takes `&PdfDocument`)
/// can run in a unit test. The encoding dict and /Differences array below
/// use only inline objects, so the document is never actually dereferenced.
fn minimal_pdf_doc() -> crate::document::PdfDocument {
    let pdf = b"%PDF-1.4\n\
            1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
            2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
            3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>\nendobj\n\
            xref\n\
            0 4\n\
            0000000000 65535 f \n\
            0000000009 00000 n \n\
            0000000058 00000 n \n\
            0000000115 00000 n \n\
            trailer\n<< /Size 4 /Root 1 0 R >>\n\
            startxref\n197\n%%EOF\n";
    crate::document::PdfDocument::from_bytes(pdf.to_vec()).expect("minimal PDF should parse")
}

/// A synthetic CMMI-like encoding dict that parks `/period` at code 58.
fn cmmi_like_encoding_obj() -> Object {
    let mut enc: HashMap<String, Object> = HashMap::new();
    enc.insert(
        "Differences".to_string(),
        Object::Array(vec![
            Object::Integer(44),
            Object::Name("arrowhookleft".to_string()),
            Object::Integer(58),
            Object::Name("period".to_string()),
        ]),
    );
    Object::Dictionary(enc)
}

fn encoding_naming_code_65(glyph_name: &str) -> Object {
    let mut enc: HashMap<String, Object> = HashMap::new();
    enc.insert(
        "Differences".to_string(),
        Object::Array(vec![Object::Integer(65), Object::Name(glyph_name.to_string())]),
    );
    Object::Dictionary(enc)
}

/// Build a CMMI-like simple font with the given ToUnicode CMap bytes and a
/// `/Differences 58 /period` side map (and matching Custom encoding entry).
fn cmmi_like_font(to_unicode: Option<&[u8]>, custom_char_for_58: char) -> FontInfo {
    let mut diff_glyph_names: HashMap<u8, String> = HashMap::new();
    diff_glyph_names.insert(58, "period".to_string());
    let mut custom_map: HashMap<u8, char> = HashMap::new();
    custom_map.insert(58, custom_char_for_58);
    make_font(|f| {
        f.base_font = "SQLQIW+CMMI10".to_string();
        f.subtype = "Type1".to_string();
        f.flags = Some(4);
        f.encoding = Encoding::Custom(custom_map);
        f.to_unicode = to_unicode.map(|b| LazyCMap::new(b.to_vec()));
        f.diff_glyph_names = diff_glyph_names;
    })
}

/// Build a synthetic single-page PDF whose object 4 is a Type0 font with
/// the given base name, /Encoding name, descendant /CIDSystemInfo
/// Ordering, and (optionally) an extra raw entry spliced into the
/// descendant's FontDescriptor (e.g. `/FontFile3 99 0 R` pointing at a
/// non-existent object to model a present-but-unextractable program).
fn build_predefined_cidfont_pdf(
    base_font: &str,
    encoding_name: &str,
    ordering: &str,
    descriptor_extra: &str,
) -> Vec<u8> {
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");

    let o1 = pdf.len();
    pdf.extend_from_slice(b"1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n");
    let o2 = pdf.len();
    pdf.extend_from_slice(b"2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n");
    let o3 = pdf.len();
    pdf.extend_from_slice(
        b"3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
              /Resources << /Font << /F1 4 0 R >> >> >> endobj\n",
    );
    let o4 = pdf.len();
    pdf.extend_from_slice(
        format!(
            "4 0 obj << /Type /Font /Subtype /Type0 /BaseFont /{base_font} \
                 /Encoding /{encoding_name} /DescendantFonts [5 0 R] >> endobj\n"
        )
        .as_bytes(),
    );
    let o5 = pdf.len();
    pdf.extend_from_slice(
        format!(
            "5 0 obj << /Type /Font /Subtype /CIDFontType0 /BaseFont /{base_font} \
                 /CIDSystemInfo << /Registry (Adobe) /Ordering ({ordering}) /Supplement 6 >> \
                 /FontDescriptor 6 0 R /DW 1000 >> endobj\n"
        )
        .as_bytes(),
    );
    let o6 = pdf.len();
    pdf.extend_from_slice(
        format!(
            "6 0 obj << /Type /FontDescriptor /FontName /{base_font} /Flags 6 \
                 /FontBBox [-170 -331 1024 903] /ItalicAngle 0 /Ascent 723 \
                 /Descent -241 /CapHeight 709 /StemV 69 {descriptor_extra} >> endobj\n"
        )
        .as_bytes(),
    );

    let xref = pdf.len();
    pdf.extend_from_slice(b"xref\n0 7\n0000000000 65535 f \n");
    for off in [o1, o2, o3, o4, o5, o6] {
        pdf.extend_from_slice(format!("{:010} 00000 n \n", off).as_bytes());
    }
    pdf.extend_from_slice(format!("trailer << /Size 7 /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n", xref).as_bytes());
    pdf
}

/// Parse object 4 of a [`build_predefined_cidfont_pdf`] document through
/// the real `FontInfo::from_dict` path and return the resulting FontInfo.
fn parse_predefined_cidfont(base_font: &str, encoding_name: &str, ordering: &str, descriptor_extra: &str) -> FontInfo {
    let pdf = build_predefined_cidfont_pdf(base_font, encoding_name, ordering, descriptor_extra);
    let doc = crate::document::PdfDocument::from_bytes(pdf).expect("synthetic PDF must parse");
    let font_obj = doc
        .load_object(crate::object::ObjectRef::new(4, 0))
        .expect("load Type0 font dict");
    FontInfo::from_dict(&font_obj, &doc).expect("FontInfo::from_dict")
}

fn pdf_from_object_bodies(bodies: &[&str]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for offset in offsets.iter() {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer << /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

/// 5_000 full 65_536-CID ranges would expand 327 million entries; the budget admits whole ranges
/// until the next would pass it, so the expansion stops within one range of the cap.
fn assert_cid_range_expansion_hit_the_budget() {
    let expanded = CID_RANGE_INSERTS.get();
    assert!(
        (MAX_CID_RANGE_INSERTS - 65_536..=MAX_CID_RANGE_INSERTS).contains(&expanded),
        "{expanded} CID range entries expanded for a budget of {MAX_CID_RANGE_INSERTS}"
    );
}

/// A TrueType program whose only table is a format-4 cmap mapping `code` to `gid`.
fn truetype_program_with_cmap(code: u16, gid: u16) -> Vec<u8> {
    let sfnt_header = [0x0001, 0x0000, 1, 16, 0, 0];
    let cmap_record = [0x636D, 0x6170, 0, 0, 0, 28, 0, 0];
    let cmap_header = [0, 1, 3, 1, 0, 12];
    let format4 = [
        4,
        32,
        0,
        4,
        0,
        0,
        0,
        code,
        0xFFFF,
        0,
        code,
        0xFFFF,
        gid.wrapping_sub(code),
        1,
        0,
        0,
    ];
    [&sfnt_header[..], &cmap_record[..], &cmap_header[..], &format4[..]]
        .concat()
        .into_iter()
        .flat_map(u16::to_be_bytes)
        .collect()
}

/// Object 3 of a document whose Type0 font has a descendant of `cid_font_type` embedding a
/// /FontFile2 that maps glyph 3 to `A`.
fn parse_type0_with_descendant_font_file2(cid_font_type: &str) -> FontInfo {
    let program: String = truetype_program_with_cmap(0x41, 3)
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    let descendant = format!(
        "<< /Type /Font /Subtype /{cid_font_type} /BaseFont /Foo \
             /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
             /FontDescriptor 5 0 R >>"
    );
    let font_file = format!(
        "<< /Filter /ASCIIHexDecode /Length {} >>\nstream\n{program}>\nendstream",
        program.len() + 1
    );
    let pdf = pdf_from_object_bodies(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [] /Count 0 >>",
        "<< /Type /Font /Subtype /Type0 /BaseFont /Foo /Encoding /Identity-H /DescendantFonts [4 0 R] >>",
        &descendant,
        "<< /Type /FontDescriptor /FontName /Foo /Flags 4 /FontFile2 6 0 R >>",
        &font_file,
    ]);
    let doc = crate::document::PdfDocument::from_bytes(pdf).expect("synthetic PDF must parse");
    let font_obj = doc.load_object(crate::object::ObjectRef::new(3, 0)).unwrap();
    FontInfo::from_dict(&font_obj, &doc).expect("FontInfo::from_dict")
}

fn truetype_font(base_font: &str, code: u16) -> FontInfo {
    make_font(|f| {
        f.base_font = base_font.to_string();
        f.subtype = "TrueType".to_string();
        f.is_truetype_font = true;
        f.embedded_font_data = Some(Arc::new(truetype_program_with_cmap(code, 3)));
    })
}

fn type0_font_without_program(base_font: &str, encoding: Encoding) -> FontInfo {
    make_font(|f| {
        f.base_font = base_font.to_string();
        f.subtype = "Type0".to_string();
        f.encoding = encoding;
    })
}

mod cid_metrics;
mod encoding_and_weight;
mod named_base_encoding;
mod nonstandard_symbol_fonts;
mod standard_encodings;
mod tounicode_recovery;

#[test]
fn the_unicode_memo_stops_growing_at_its_cap() {
    let font = make_font(|_| {});
    let codes = MAX_UNICODE_MEMO_ENTRIES as u32 + 64;

    for code in 0..codes {
        let _ = font.char_to_unicode(code);
    }

    assert_eq!(font.type0_unicode_memo.read().unwrap().len(), MAX_UNICODE_MEMO_ENTRIES);
    assert_eq!(font.char_to_unicode(65), font.char_to_unicode(65));
}

#[test]
fn a_decimal_glyph_name_spells_no_control_character() {
    assert_eq!(decimal_glyph_name_to_unicode("10"), None);
    assert_eq!(decimal_glyph_name_to_unicode("72"), Some('H'));
}
