//! A cross-reference stream or an object stream is structural: it holds one short row or one small
//! dictionary per object, so a valid file can compress it far past 100:1. The ratio check must not
//! refuse it, and the bound that replaces the ratio check must still refuse a decompression bomb
//! dressed as one of these two stream kinds.

use flate2::Compression;
use flate2::write::ZlibEncoder;
use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Write};
use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::object::{Object, ObjectRef};
use xberg_native_pdf::xref::{find_xref_offset, parse_xref};

/// The object cache budget: the most an object stream may inflate to.
const OBJECT_STREAM_CAP: usize = 64 * 1024 * 1024;

const VOCAB: [&str; 40] = [
    "river", "lantern", "copper", "meadow", "ledger", "orchard", "harbor", "window", "winter", "garden", "bridge",
    "candle", "pencil", "marble", "thunder", "velvet", "compass", "anchor", "basket", "saddle", "timber", "pillar",
    "quartz", "ribbon", "shelter", "tunnel", "upland", "violet", "wander", "yellow", "zephyr", "amber", "breeze",
    "cobble", "drift", "ember", "fable", "glacier", "hollow", "island",
];
const ALPHA: &str = "abcdefghijklmnopqrstuvwxyz ";

#[derive(Clone)]
struct Spec {
    /// `/Size` of the xref stream; a large value makes the stream compress past 100:1.
    xref_size: usize,
    /// Rows written to the xref stream, when different from `/Size`.
    xref_rows: Option<usize>,
    /// Write the rows through this PNG predictor (10 to 15), which adds one tag byte to every row.
    predictor: Option<u32>,
    /// `/Index` ranges of the xref stream, as (first object, count); the rows follow them in order.
    xref_index: Option<Vec<(usize, usize)>>,
    /// Elements of a zero array packed next to the fonts in the object stream.
    objstm_pad_elements: usize,
    /// Zero-pad the decoded object stream to exactly this many bytes.
    objstm_decoded_len: Option<usize>,
}

impl Spec {
    fn small() -> Self {
        Self {
            xref_size: 16,
            xref_rows: None,
            predictor: None,
            xref_index: None,
            objstm_pad_elements: 0,
            objstm_decoded_len: None,
        }
    }
}

fn code_of(ch: char) -> u16 {
    ALPHA.find(ch).expect("letter in alphabet") as u16 + 1
}

fn page_words(page: usize) -> Vec<String> {
    (0..40)
        .map(|i| VOCAB[(page * 7 + i * 13 + i * i / 3) % VOCAB.len()].to_string())
        .collect()
}

fn content_for(words: &[String]) -> Vec<u8> {
    let mut lines = Vec::new();
    let mut y = 720;
    for chunk in words.chunks(8) {
        let hex: String = chunk.join(" ").chars().map(|c| format!("{:04X}", code_of(c))).collect();
        lines.push(format!("BT /F1 12 Tf 72 {y} Td <{hex}> Tj ET"));
        y -= 18;
    }
    lines.join("\n").into_bytes()
}

fn to_unicode() -> Vec<u8> {
    let rows: Vec<String> = ALPHA
        .chars()
        .map(|c| format!("<{:04X}> <{:04X}>", code_of(c), c as u32))
        .collect();
    format!(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def /CMapType 2 def\n\
         1 begincodespacerange <0000> <FFFF> endcodespacerange\n\
         {} beginbfchar\n{}\nendbfchar\nendcmap CMapName currentdict /CMap defineresource pop end end\n",
        rows.len(),
        rows.join("\n")
    )
    .into_bytes()
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn put_object(out: &mut Vec<u8>, offsets: &mut BTreeMap<usize, usize>, num: usize, dict: &str, data: Option<&[u8]>) {
    offsets.insert(num, out.len());
    out.extend_from_slice(format!("{num} 0 obj\n").as_bytes());
    match data {
        None => out.extend_from_slice(format!("<< {dict} >>\nendobj\n").as_bytes()),
        Some(data) => {
            out.extend_from_slice(format!("<< {dict} /Length {} >>\nstream\n", data.len()).as_bytes());
            out.extend_from_slice(data);
            out.extend_from_slice(b"\nendstream\nendobj\n");
        }
    }
}

/// Three text pages in a Type0 font with Identity-H codes. The font dictionaries sit inside an
/// object stream, so a reader that loses the object stream reads the page codes as raw bytes.
/// Objects: 1 catalog, 2 pages, 3..5 pages, 6..8 contents, 9 ToUnicode, 10 object stream, 11 xref
/// stream; inside the object stream: 12 font, 13 CID font, 14 descriptor, 15 padding.
fn build(spec: &Spec) -> (Vec<u8>, Vec<String>) {
    let pages: Vec<Vec<String>> = (0..3).map(page_words).collect();
    let mut out = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = BTreeMap::new();

    put_object(&mut out, &mut offsets, 1, "/Type /Catalog /Pages 2 0 R", None);
    put_object(
        &mut out,
        &mut offsets,
        2,
        "/Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3",
        None,
    );
    for i in 0..3 {
        let dict = format!(
            "/Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R /Resources << /Font << /F1 12 0 R >> >>",
            6 + i
        );
        put_object(&mut out, &mut offsets, 3 + i, &dict, None);
    }
    for (i, words) in pages.iter().enumerate() {
        put_object(&mut out, &mut offsets, 6 + i, "", Some(&content_for(words)));
    }
    put_object(&mut out, &mut offsets, 9, "", Some(&to_unicode()));

    let mut inner: Vec<(usize, Vec<u8>)> = vec![
        (
            12,
            b"<< /Type /Font /Subtype /Type0 /BaseFont /SynthSans /Encoding /Identity-H \
              /DescendantFonts [13 0 R] /ToUnicode 9 0 R >>"
                .to_vec(),
        ),
        (
            13,
            b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /SynthSans /CIDSystemInfo \
              << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor 14 0 R /DW 500 >>"
                .to_vec(),
        ),
        (
            14,
            b"<< /Type /FontDescriptor /FontName /SynthSans /Flags 4 /FontBBox [0 -200 1000 900] \
              /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 >>"
                .to_vec(),
        ),
    ];
    if spec.objstm_pad_elements > 0 {
        let zeros = vec!["0"; spec.objstm_pad_elements].join(" ");
        inner.push((15, format!("<< /Pad [{zeros}] >>").into_bytes()));
    }
    let mut header = String::new();
    let mut body = Vec::new();
    for (num, object) in &inner {
        header.push_str(&format!("{num} {} ", body.len()));
        body.extend_from_slice(object);
        body.push(b'\n');
    }
    let first = header.len();
    let mut objstm_raw = header.into_bytes();
    objstm_raw.extend_from_slice(&body);
    if let Some(len) = spec.objstm_decoded_len {
        assert!(
            len >= objstm_raw.len(),
            "the object stream is longer than the requested size"
        );
        objstm_raw.resize(len, 0);
    }
    let objstm_data = zlib(&objstm_raw);
    put_object(
        &mut out,
        &mut offsets,
        10,
        &format!("/Type /ObjStm /N {} /First {first} /Filter /FlateDecode", inner.len()),
        Some(&objstm_data),
    );

    let size = spec.xref_size.max(16);
    let xref_offset = out.len();
    let mut rows = Vec::new();
    for n in 0..spec.xref_rows.unwrap_or(size) {
        let mut row = [0u8; 6];
        if let Some(&offset) = offsets.get(&n) {
            row[0] = 1;
            row[1..5].copy_from_slice(&(offset as u32).to_be_bytes());
        } else if n == 11 {
            row[0] = 1;
            row[1..5].copy_from_slice(&(xref_offset as u32).to_be_bytes());
        } else if let Some(index) = inner.iter().position(|(num, _)| *num == n) {
            row[0] = 2;
            row[1..5].copy_from_slice(&10u32.to_be_bytes());
            row[5] = index as u8;
        }
        if spec.predictor.is_some() {
            rows.push(0);
        }
        rows.extend_from_slice(&row);
    }
    let parms = match spec.predictor {
        Some(predictor) => format!("/DecodeParms << /Predictor {predictor} /Columns 6 >>"),
        None => String::new(),
    };
    let index = match &spec.xref_index {
        Some(ranges) => {
            let pairs: Vec<String> = ranges.iter().map(|(first, count)| format!("{first} {count}")).collect();
            format!("/Index [{}]", pairs.join(" "))
        }
        None => String::new(),
    };
    let compressed = zlib(&rows);
    out.extend_from_slice(
        format!(
            "11 0 obj\n<< /Type /XRef /Size {size} /W [1 4 1] /Root 1 0 R /Filter /FlateDecode {index} {parms} /Length {} >>\nstream\n",
            compressed.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(&compressed);
    out.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes());

    let mut words: Vec<String> = pages.into_iter().flatten().collect();
    words.sort();
    (out, words)
}

fn document_words(pdf: Vec<u8>) -> Vec<String> {
    let doc = PdfDocument::from_bytes(pdf).expect("the document opens");
    let mut words = Vec::new();
    for page in 0..doc.page_count().expect("page count") {
        words.extend(
            doc.extract_text(page)
                .expect("page text")
                .split_whitespace()
                .map(str::to_string),
        );
    }
    words.sort();
    words
}

fn xref_reads(pdf: &[u8]) -> Result<bool, String> {
    let mut cursor = Cursor::new(pdf.to_vec());
    let offset = find_xref_offset(&mut cursor).map_err(|e| e.to_string())?;
    parse_xref(&mut cursor, offset)
        .map(|table| table.contains(14))
        .map_err(|e| e.to_string())
}

fn font_resolves(pdf: Vec<u8>) -> bool {
    let doc = PdfDocument::from_bytes(pdf).expect("the document opens");
    matches!(doc.load_object(ObjectRef::new(12, 0)), Ok(Object::Dictionary(_)))
}

#[test]
fn small_structural_streams_read_every_word() {
    let (pdf, expected) = build(&Spec::small());
    assert_eq!(xref_reads(&pdf), Ok(true));
    assert_eq!(document_words(pdf), expected);
}

#[test]
fn object_stream_past_100_to_1_keeps_its_fonts() {
    let spec = Spec {
        objstm_pad_elements: 150_000,
        ..Spec::small()
    };
    let (pdf, expected) = build(&spec);
    assert_eq!(xref_reads(&pdf), Ok(true));
    assert_eq!(document_words(pdf), expected);
}

#[test]
fn xref_stream_past_100_to_1_is_read_not_rebuilt() {
    let spec = Spec {
        xref_size: 150_000,
        ..Spec::small()
    };
    let (pdf, expected) = build(&spec);
    assert_eq!(
        xref_reads(&pdf),
        Ok(true),
        "the xref stream is refused and the file would be rebuilt"
    );
    assert_eq!(document_words(pdf), expected);
}

#[test]
fn xref_stream_with_png_predictor_past_100_to_1_is_read_not_rebuilt() {
    let spec = Spec {
        xref_size: 150_000,
        predictor: Some(12),
        ..Spec::small()
    };
    let (pdf, expected) = build(&spec);
    assert_eq!(
        xref_reads(&pdf),
        Ok(true),
        "the predictor tag byte of each row counts toward the exact size"
    );
    assert_eq!(document_words(pdf), expected);
}

#[test]
fn xref_stream_with_every_png_predictor_past_100_to_1_is_read_not_rebuilt() {
    for predictor in [10, 11, 12, 13, 14, 15] {
        let spec = Spec {
            xref_size: 150_000,
            predictor: Some(predictor),
            ..Spec::small()
        };
        let (pdf, _) = build(&spec);
        assert_eq!(
            xref_reads(&pdf),
            Ok(true),
            "predictor {predictor} writes a tag byte per row, so it counts toward the exact size"
        );
    }
}

#[test]
fn xref_stream_exact_size_is_the_sum_of_the_index_counts_not_size() {
    let spec = Spec {
        xref_size: 150_000,
        xref_rows: Some(100_000),
        xref_index: Some(vec![(0, 60_000), (60_000, 40_000)]),
        ..Spec::small()
    };
    let (pdf, _) = build(&spec);
    assert_eq!(
        xref_reads(&pdf),
        Ok(true),
        "the /Index counts sum to fewer entries than /Size, and the rows match the sum"
    );
}

#[test]
fn object_stream_inflating_to_the_cap_is_decoded() {
    let spec = Spec {
        objstm_decoded_len: Some(OBJECT_STREAM_CAP),
        ..Spec::small()
    };
    let (pdf, _) = build(&spec);
    assert!(font_resolves(pdf));
}

#[test]
fn object_stream_bomb_past_the_cap_is_refused() {
    let spec = Spec {
        objstm_decoded_len: Some(OBJECT_STREAM_CAP + 1),
        ..Spec::small()
    };
    let (pdf, _) = build(&spec);
    assert!(!font_resolves(pdf), "an object stream past the cap must not be decoded");
}

#[test]
fn xref_stream_bomb_longer_than_its_size_is_refused() {
    let spec = Spec {
        xref_size: 150_000,
        xref_rows: Some(150_000 + 2_000_000),
        ..Spec::small()
    };
    let (pdf, _) = build(&spec);
    assert_ne!(
        xref_reads(&pdf),
        Ok(true),
        "an xref stream larger than /Size allows must be refused"
    );
}

#[test]
fn xref_stream_a_few_rows_longer_than_its_size_falls_back_to_the_ratio_check() {
    let spec = Spec {
        xref_size: 150_000,
        xref_rows: Some(150_000 + 10),
        ..Spec::small()
    };
    let (pdf, _) = build(&spec);
    assert_ne!(
        xref_reads(&pdf),
        Ok(true),
        "a size that is not the exact expected size keeps the 100:1 check"
    );
}

#[test]
fn xref_stream_bomb_with_predictor_longer_than_its_size_is_refused() {
    let spec = Spec {
        xref_size: 150_000,
        xref_rows: Some(150_000 + 2_000_000),
        predictor: Some(12),
        ..Spec::small()
    };
    let (pdf, _) = build(&spec);
    assert_ne!(xref_reads(&pdf), Ok(true));
}

fn stream_object(kind: &str, decoded: &[u8]) -> Object {
    let dict: HashMap<String, Object> = HashMap::from([
        ("Type".to_string(), Object::Name(kind.to_string())),
        ("Filter".to_string(), Object::Name("FlateDecode".to_string())),
    ]);
    Object::Stream {
        dict,
        data: zlib(decoded).into(),
    }
}

#[test]
fn a_stream_that_only_claims_to_be_an_object_stream_keeps_the_ratio_check() {
    let zeros = vec![0u8; 4 * 1024 * 1024];
    for kind in ["ObjStm", "XObject", "Metadata", "Page"] {
        assert!(
            stream_object(kind, &zeros).decode_stream_data().is_err(),
            "a /Type /{kind} stream decoded as a plain stream keeps the 100:1 check"
        );
    }
}

#[test]
fn a_stream_parsed_as_an_object_stream_passes_100_to_1() {
    let mut raw = b"12 0 << /K 1 >>".to_vec();
    raw.resize(4 * 1024 * 1024, 0);
    let dict: HashMap<String, Object> = HashMap::from([
        ("Type".to_string(), Object::Name("ObjStm".to_string())),
        ("Filter".to_string(), Object::Name("FlateDecode".to_string())),
        ("N".to_string(), Object::Integer(1)),
        ("First".to_string(), Object::Integer(5)),
    ]);
    let stream = Object::Stream {
        dict,
        data: zlib(&raw).into(),
    };
    let objects = xberg_native_pdf::objstm::parse_object_stream(&stream).expect("the object stream parses");
    assert!(objects.contains_key(&12));
}
