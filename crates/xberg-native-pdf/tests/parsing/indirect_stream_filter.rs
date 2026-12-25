//! A stream's `/Filter` entry, or a member of its filter array, may be an indirect reference
//! (ISO 32000-1:2008, Section 7.3.10). Treating it as absent left the content stream encoded and
//! the page without any text.

use xberg_native_pdf::PdfDocument;

/// A one-page PDF whose content stream is ASCIIHex-encoded, with `filter_entry` as its `/Filter`
/// value and `extra` appended as object 6.
fn pdf_with_filter(filter_entry: &str, extra: &str) -> Vec<u8> {
    let content = "BT /F1 12 Tf 72 700 Td (Indirect filter) Tj ET";
    let encoded = ascii_hex(content);
    build_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!(
            "<< /Filter {filter_entry} /Length {} >>\nstream\n{encoded}\nendstream",
            encoded.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        extra.to_string(),
    ])
}

fn ascii_hex(content: &str) -> String {
    let mut encoded: String = content.bytes().map(|byte| format!("{byte:02x}")).collect();
    encoded.push('>');
    encoded
}

/// Numbers `objects` from 1 and appends the cross-reference table; object 1 is the catalog.
fn build_pdf(objects: &[String]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

/// The page content is unencoded and only draws `/Fm`, whose own `/Filter` is a reference.
fn pdf_with_form_filter() -> Vec<u8> {
    let draw = "/Fm Do";
    let encoded = ascii_hex("BT /F1 12 Tf 72 700 Td (Indirect filter) Tj ET");
    build_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /XObject << /Fm 7 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{draw}\nendstream", draw.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "/ASCIIHexDecode".to_string(),
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> \
             /Filter 6 0 R /Length {} >>\nstream\n{encoded}\nendstream",
            encoded.len()
        ),
    ])
}

fn page_text(pdf: Vec<u8>) -> String {
    let document = PdfDocument::from_bytes(pdf).expect("the PDF must open");
    document
        .extract_text(0)
        .expect("the page must extract")
        .trim()
        .to_string()
}

#[test]
fn filter_name_behind_a_reference_is_applied() {
    assert_eq!(
        page_text(pdf_with_filter("6 0 R", "/ASCIIHexDecode")),
        "Indirect filter"
    );
}

#[test]
fn filter_array_behind_a_reference_is_applied() {
    assert_eq!(
        page_text(pdf_with_filter("6 0 R", "[/ASCIIHexDecode]")),
        "Indirect filter"
    );
}

#[test]
fn filter_array_member_behind_a_reference_is_applied() {
    assert_eq!(
        page_text(pdf_with_filter("[6 0 R]", "/ASCIIHexDecode")),
        "Indirect filter"
    );
}

#[test]
fn form_xobject_filter_behind_a_reference_is_applied() {
    assert_eq!(page_text(pdf_with_form_filter()), "Indirect filter");
}

fn extraction_result(pdf: Vec<u8>) -> Result<String, String> {
    let document = PdfDocument::from_bytes(pdf).map_err(|error| error.to_string())?;
    document
        .extract_text(0)
        .map(|text| text.trim().to_string())
        .map_err(|error| error.to_string())
}

#[test]
fn filter_member_resolving_to_an_array_is_rejected_without_expansion() {
    let inner = format!("[{}]", "/ASCIIHexDecode ".repeat(1000));
    let outer = format!("[{}]", "6 0 R ".repeat(1000));
    assert_eq!(extraction_result(pdf_with_filter(&outer, &inner)), Ok(String::new()));
}

#[test]
fn filter_array_within_the_cap_is_applied_and_over_it_is_rejected() {
    let within = format!("[6 0 R {}]", "/Crypt ".repeat(31));
    assert_eq!(
        extraction_result(pdf_with_filter(&within, "/ASCIIHexDecode")),
        Ok("Indirect filter".to_string())
    );
    let over = format!("[6 0 R {}]", "/Crypt ".repeat(32));
    assert_eq!(
        extraction_result(pdf_with_filter(&over, "/ASCIIHexDecode")),
        Ok(String::new())
    );
}

/// Like `pdf_with_filter`, but the content stream is stored as plain text, so only a reader that
/// takes the `/Filter` entry for no filter shows its text.
fn pdf_with_plain_content(filter_entry: &str, extra: &str) -> Vec<u8> {
    let content = "BT /F1 12 Tf 72 700 Td (Indirect filter) Tj ET";
    build_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!(
            "<< /Filter {filter_entry} /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        extra.to_string(),
    ])
}

#[test]
fn filter_reference_to_null_leaves_the_content_undecoded() {
    assert_eq!(page_text(pdf_with_plain_content("6 0 R", "null")), "Indirect filter");
}

fn content_words(filter: &str, extra: &str) -> usize {
    let content = "BT /F1 12 Tf 72 700 Td (Indirect filter) Tj ET";
    let pdf = build_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Filter {filter} /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        extra.to_string(),
    ]);
    PdfDocument::from_bytes(pdf)
        .ok()
        .and_then(|document| document.extract_text(0).ok())
        .map_or(0, |text| text.split_whitespace().count())
}

#[test]
fn filter_member_kinds_are_read_as_no_filter() {
    let stream = "<< /Length 0 >>\nstream\n\nendstream";
    for (filter, extra) in [
        ("6 0 R", "42"),
        ("[6 0 R]", "42"),
        ("[6 0 R]", "<< /A 1 >>"),
        ("[6 0 R]", stream),
        ("[6 0 R]", "null"),
        ("[42]", "null"),
    ] {
        assert_eq!(
            content_words(filter, extra),
            2,
            "/Filter {filter} with object 6 {extra}"
        );
    }
}

#[test]
fn filter_reference_to_an_integer_is_read_as_no_filter() {
    assert_eq!(page_text(pdf_with_plain_content("6 0 R", "7")), "Indirect filter");
}

#[test]
fn filter_reference_to_a_stream_is_read_as_no_filter() {
    let stream = "<< /Length 3 >>\nstream\nabc\nendstream";
    assert_eq!(page_text(pdf_with_plain_content("6 0 R", stream)), "Indirect filter");
}

#[test]
fn filter_reference_to_the_stream_itself_is_read_as_no_filter() {
    assert_eq!(page_text(pdf_with_plain_content("4 0 R", "null")), "Indirect filter");
}

#[test]
fn filter_member_resolving_to_an_array_is_not_taken_for_no_filter() {
    // Plain content: were the nested array skipped as a non-name member, the stream would decode
    // as unfiltered and show its text. A member that is not a name refuses the stream instead.
    let pdf = pdf_with_plain_content("[6 0 R]", "[/ASCIIHexDecode]");
    assert_eq!(extraction_result(pdf), Ok(String::new()));
}

fn pdf_with_plain_content_and_filter(filter_entry: &str) -> Vec<u8> {
    let content = "BT /F1 12 Tf 72 700 Td (Indirect filter) Tj ET";
    build_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!(
            "<< /Filter {filter_entry} /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "null".to_string(),
    ])
}

#[test]
fn filter_array_member_resolving_to_null_or_nothing_is_no_filter() {
    assert_eq!(
        page_text(pdf_with_plain_content_and_filter("[6 0 R]")),
        "Indirect filter"
    );
    assert_eq!(
        page_text(pdf_with_plain_content_and_filter("[9 0 R]")),
        "Indirect filter"
    );
}

/// 6,000 streams naming one 150,000-entry filter array: refusing it must not copy the array for
/// each stream (900 million name copies), so the bound is far from a read in place.
#[test]
fn a_huge_shared_filter_array_is_refused_without_a_copy_per_stream() {
    let streams = 6_000;
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents [{}] >>",
            (0..streams)
                .map(|index| format!("{} 0 R", 5 + index))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        format!("[{}]", "/ASCIIHexDecode ".repeat(150_000)),
    ];
    for _ in 0..streams {
        objects.push("<< /Filter 4 0 R /Length 3 >>\nstream\nabc\nendstream".to_string());
    }
    let started = std::time::Instant::now();
    let _ = extraction_result(build_pdf(&objects));
    let elapsed = started.elapsed();
    assert!(elapsed < std::time::Duration::from_secs(10), "{elapsed:?}");
}
