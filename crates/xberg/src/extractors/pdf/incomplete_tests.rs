//! A PDF that lost bytes must say so; a sound one must stay quiet.

use std::io::Write;

use crate::ExtractInput;
use crate::core::config::ExtractionConfig;

/// One page: the `/Contents` value and, when the page owns one, its content object's body.
struct Page {
    contents: String,
    stream: Option<Vec<u8>>,
}

fn flate(text: &str) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(text.as_bytes()).expect("compress");
    encoder.finish().expect("finish")
}

fn text_operators(page: usize) -> String {
    let lines: String = (0..20)
        .map(|line| {
            format!(
                "0 -14 Td (Ledger page {page} line {line} amount {}) Tj ",
                line * 37 + page
            )
        })
        .collect();
    format!("BT /F1 10 Tf 50 750 Td {lines}ET")
}

fn stream_object(data: &[u8], filter: &str) -> Vec<u8> {
    let mut body = format!("<< /Length {}{filter} >>\nstream\n", data.len()).into_bytes();
    body.extend_from_slice(data);
    body.extend_from_slice(b"\nendstream");
    body
}

/// Page `index` (0-based) owns object `4 + 2 * index` and, for its content, `5 + 2 * index`.
fn text_page(index: usize) -> Page {
    Page {
        contents: format!("{} 0 R", 5 + 2 * index),
        stream: Some(stream_object(text_operators(index + 1).as_bytes(), "")),
    }
}

fn build_pdf(pages: &[Page]) -> Vec<u8> {
    let kids: String = (0..pages.len()).map(|i| format!("{} 0 R ", 4 + 2 * i)).collect();
    let mut objects: Vec<(usize, Vec<u8>)> = vec![
        (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
        (
            2,
            format!("<< /Type /Pages /Count {} /Kids [{kids}] >>", pages.len()).into_bytes(),
        ),
        (3, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec()),
    ];
    for (index, page) in pages.iter().enumerate() {
        let dict = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> \
             /Contents {} >>",
            page.contents
        );
        objects.push((4 + 2 * index, dict.into_bytes()));
        if let Some(stream) = &page.stream {
            objects.push((5 + 2 * index, stream.clone()));
        }
    }

    let size = 4 + 2 * pages.len();
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = vec![None; size];
    for (number, body) in &objects {
        offsets[*number] = Some(pdf.len());
        pdf.extend_from_slice(format!("{number} 0 obj\n").as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in &offsets[1..] {
        let entry = match offset {
            Some(offset) => format!("{offset:010} 00000 n \n"),
            None => "0000000000 00000 f \n".to_string(),
        };
        pdf.extend_from_slice(entry.as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

fn three_pages() -> Vec<Page> {
    (0..3).map(text_page).collect()
}

fn with_wrong_startxref(pdf: &[u8]) -> Vec<u8> {
    let at = pdf.windows(9).rposition(|w| w == b"startxref").expect("startxref");
    let mut out = pdf[..at].to_vec();
    out.extend_from_slice(b"startxref\n7\n%%EOF\n");
    out
}

/// The warnings about lost content, as `source: message`.
async fn loss_warnings(pdf: Vec<u8>) -> Vec<String> {
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(pdf, "application/pdf", None);
    let result = crate::extract(input, &config).await.expect("the file still opens");
    result.results[0]
        .processing_warnings
        .iter()
        .filter(|w| w.source == "pdf_unreadable_pages" || w.source == "pdf_truncated")
        .map(|w| format!("{}: {}", w.source, w.message))
        .collect()
}

#[tokio::test]
async fn a_cut_off_pdf_warns_that_it_ends_early() {
    let pdf = build_pdf(&three_pages());
    // Just inside the last page's content object. ~keep
    let at = pdf
        .windows(7)
        .position(|w| w == b"9 0 obj")
        .expect("last content object")
        + 60;
    let warnings = loss_warnings(pdf[..at].to_vec()).await;
    assert!(
        warnings
            .iter()
            .any(|w| w.starts_with("pdf_truncated: The PDF ends early")),
        "got {warnings:?}"
    );
}

#[tokio::test]
async fn a_pdf_cut_off_inside_a_later_revision_warns_that_it_ends_early() {
    let mut pdf = build_pdf(&three_pages());
    pdf.extend_from_slice(b"9 0 obj\n<< /Length 5000 >>\nstream\nBT /F1 10 Tf 50 750 Td (New rev");
    let warnings = loss_warnings(pdf).await;
    assert_eq!(warnings.len(), 1, "got {warnings:?}");
    assert!(warnings[0].starts_with("pdf_truncated"), "got {warnings:?}");
}

#[tokio::test]
async fn a_page_whose_content_object_is_missing_is_named() {
    let mut pages = three_pages();
    pages[1] = Page {
        contents: "99 0 R".to_string(),
        stream: None,
    };
    let warnings = loss_warnings(build_pdf(&pages)).await;
    assert_eq!(warnings.len(), 1, "got {warnings:?}");
    assert!(warnings[0].contains("page(s) 2;"), "got {warnings:?}");
}

#[tokio::test]
async fn a_missing_item_of_a_content_array_is_named() {
    let mut pages = three_pages();
    pages[2].contents = "[9 0 R 99 0 R]".to_string();
    let warnings = loss_warnings(build_pdf(&pages)).await;
    assert_eq!(warnings.len(), 1, "got {warnings:?}");
    assert!(warnings[0].contains("page(s) 3;"), "got {warnings:?}");
}

#[tokio::test]
async fn a_content_stream_that_ends_early_is_named() {
    let mut pages = three_pages();
    let data = flate(&text_operators(1));
    pages[0].stream = Some(stream_object(&data[..data.len() / 2], " /Filter /FlateDecode"));
    let warnings = loss_warnings(build_pdf(&pages)).await;
    assert_eq!(warnings.len(), 1, "got {warnings:?}");
    assert!(warnings[0].contains("page(s) 1;"), "got {warnings:?}");
}

#[tokio::test]
async fn a_long_list_of_unreadable_pages_is_cut_short() {
    let pages: Vec<Page> = (0..14)
        .map(|_| Page {
            contents: "99 0 R".to_string(),
            stream: None,
        })
        .collect();
    let warnings = loss_warnings(build_pdf(&pages)).await;
    assert_eq!(warnings.len(), 1, "got {warnings:?}");
    assert!(warnings[0].contains("9, 10, and 4 more;"), "got {warnings:?}");
}

#[tokio::test]
async fn sound_files_do_not_warn() {
    let sound = build_pdf(&three_pages());

    let mut compressed = three_pages();
    compressed[0].stream = Some(stream_object(&flate(&text_operators(1)), " /Filter /FlateDecode"));
    // Only the zlib checksum is missing: every byte of the content is there. ~keep
    let data = flate(&text_operators(2));
    compressed[1].stream = Some(stream_object(&data[..data.len() - 4], " /Filter /FlateDecode"));
    // `0 0 R` and a freed object are blank pages, not lost ones. ~keep
    compressed.push(Page {
        contents: "0 0 R".to_string(),
        stream: None,
    });
    compressed.push(Page {
        contents: "13 0 R".to_string(),
        stream: None,
    });

    let mut junk = with_wrong_startxref(&sound);
    junk.extend(std::iter::repeat_n(0xA5_u8, 70_000));

    for (name, pdf) in [
        ("sound", sound.clone()),
        ("wrong startxref", with_wrong_startxref(&sound)),
        ("wrong startxref and trailing junk", junk),
        ("compressed and blank pages", build_pdf(&compressed)),
    ] {
        let warnings = loss_warnings(pdf).await;
        assert!(warnings.is_empty(), "{name}: {warnings:?}");
    }
}

#[tokio::test]
async fn an_unfinished_xref_after_a_completed_revision_warns() {
    let mut pdf = build_pdf(&three_pages());
    pdf.extend_from_slice(b"\nstartxref\n");
    let warnings = loss_warnings(pdf).await;
    assert_eq!(warnings.len(), 1, "got {warnings:?}");
    assert!(warnings[0].starts_with("pdf_truncated"), "got {warnings:?}");
}

#[tokio::test]
async fn a_live_null_is_blank_and_a_dictionary_is_missing_content() {
    let pages = vec![
        Page {
            contents: "5 0 R".into(),
            stream: Some(b"null".to_vec()),
        },
        Page {
            contents: "7 0 R".into(),
            stream: Some(b"<< /Length 0 >>".to_vec()),
        },
        text_page(2),
    ];
    let warnings = loss_warnings(build_pdf(&pages)).await;
    assert_eq!(warnings.len(), 1, "got {warnings:?}");
    assert!(warnings[0].contains("page(s) 2;"), "got {warnings:?}");
}

#[tokio::test]
async fn raw_deflate_and_case_folded_filters_report_only_incomplete_content() {
    let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(text_operators(1).as_bytes()).expect("compress");
    let data = encoder.finish().expect("finish");
    assert!(data.len() > 2);
    let mut pages = three_pages();
    pages[0].stream = Some(stream_object(&data, " /Filter /flatedecode"));
    pages[1].stream = Some(stream_object(&data[..data.len() / 2], " /Filter /FLATEDECODE"));
    let warnings = loss_warnings(build_pdf(&pages)).await;
    assert_eq!(warnings.len(), 1, "got {warnings:?}");
    assert!(warnings[0].contains("page(s) 2;"), "got {warnings:?}");
}

/// Two pages whose contents are members of two object streams: `null`, and an array that names the text of the
/// second page. Each stream unpacks to 27 MB from a few KB, and the reader allows about two of these for a file.
fn pdf_with_large_object_streams() -> Vec<u8> {
    let mut pdf = b"%PDF-1.5\n".to_vec();
    let mut entries = [(0u8, 0usize, 0u8); 14];
    let mut add = |pdf: &mut Vec<u8>, id: usize, body: &[u8]| {
        entries[id] = (1, pdf.len(), 0);
        pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    };
    add(&mut pdf, 1, b"<< /Type /Catalog /Pages 2 0 R >>");
    add(&mut pdf, 2, b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>");
    for (id, contents) in [(3, "5 0 R"), (4, "7 0 R")] {
        let page = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 11 0 R >> >> /Contents {contents} >>"
        );
        add(&mut pdf, id, page.as_bytes());
    }
    add(&mut pdf, 9, &stream_object(text_operators(2).as_bytes(), ""));
    add(&mut pdf, 11, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    for (id, member, padding, value) in [(8, 5, 6, "null"), (10, 7, 12, "[9 0 R]")] {
        let header = format!("{member} 0 {padding} {} ", value.len() + 1);
        let content = format!("{header}{value} ({})", "A".repeat(27 << 20));
        let extra = format!(" /Type /ObjStm /N 2 /First {} /Filter /FlateDecode", header.len());
        add(&mut pdf, id, &stream_object(&flate(&content), &extra));
    }
    entries[5] = (2, 8, 0);
    entries[6] = (2, 8, 1);
    entries[7] = (2, 10, 0);
    entries[12] = (2, 10, 1);
    let start = pdf.len();
    entries[13] = (1, start, 0);
    let table: Vec<u8> = entries
        .iter()
        .flat_map(|&(kind, offset, index)| {
            let mut entry = vec![kind];
            entry.extend_from_slice(&(offset as u32).to_be_bytes());
            entry.push(index);
            entry
        })
        .collect();
    pdf.extend_from_slice(b"13 0 obj\n");
    pdf.extend_from_slice(&stream_object(&table, " /Type /XRef /Size 14 /W [1 4 1] /Root 1 0 R"));
    pdf.extend_from_slice(format!("\nendobj\nstartxref\n{start}\n%%EOF\n").as_bytes());
    pdf
}

#[tokio::test]
async fn a_blank_page_leaves_the_object_streams_of_the_next_page_readable() {
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(pdf_with_large_object_streams(), "application/pdf", None);
    let result = crate::extract(input, &config).await.expect("the file opens");
    let content = &result.results[0].content;
    assert!(content.contains("Ledger page 2 line 19"), "got {content:?}");
}

#[tokio::test]
async fn a_page_with_too_many_content_streams_is_named() {
    let mut pages = three_pages();
    pages[1].contents = format!("[7 0 R {}]", "null ".repeat(100_000));
    let warnings = loss_warnings(build_pdf(&pages)).await;
    assert_eq!(warnings.len(), 1, "got {warnings:?}");
    assert!(warnings[0].contains("page(s) 2;"), "got {warnings:?}");
}
