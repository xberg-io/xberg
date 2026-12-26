//! An xref stream declaring `/EarlyChange 0` (ISO 32000-1 Table 8) is decoded with late change.

use std::io::Cursor;
use xberg_native_pdf::xref::parse_xref;

#[test]
fn an_xref_stream_declaring_early_change_zero_keeps_every_entry() {
    // 85 entries of 3 bytes: long enough to cross the 9-bit code width, where the two modes differ.
    let rows: Vec<u8> = (0..=253u8).chain([128]).collect();
    let encoded = weezl::encode::Encoder::new(weezl::BitOrder::Msb, 8)
        .encode(&rows)
        .expect("encode");

    let mut pdf = b"%PDF-1.5\n".to_vec();
    let offset = pdf.len();
    pdf.extend_from_slice(
        format!(
            "1 0 obj\n<< /Type /XRef /Size 85 /W [0 3 0] /Root 2 0 R /Filter /LZWDecode \
             /DecodeParms << /EarlyChange 0 >> /Length {} >>\nstream\n",
            encoded.len()
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(&encoded);
    pdf.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{offset}\n%%EOF\n").as_bytes());

    let xref = parse_xref(&mut Cursor::new(&pdf), offset as u64).expect("xref stream");

    assert_eq!(xref.get(84).map(|entry| entry.offset), Some(0x00FC_FD80));
}
