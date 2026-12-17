//! A small-capitals title drawn in two marked-content sequences prints each word once.
//!
//! A tagged title is often drawn as a full-size run (a bullet or marker plus the initial capital) in
//! one marked-content sequence and the rest of the word, a size step smaller, in the next. The two runs
//! touch, so the span fold joins small-capitals runs; ISO 32000-1:2008 §14.6 keeps runs of different
//! sequences apart, and the fold used to add the second run's text to the first without merging the
//! two, so the rest of the word came out twice: `**BORDERLANDORDERLAND`.
//!
//! The pages are invented. Each draws `**B` at 24 pt and `ORDERLAND` at 19.2 pt, the second starting
//! at the first's advance edge, upright and sheared by a third (a faux italic).
//!
//! The last test is a control for a neighbour of that fix: a one-letter initial in another font, in
//! another sequence. The fold joins that pair across sequences, as it always did, and prints the word
//! once; the test pins that, so a change to the small-capitals join cannot start repeating it.

use xberg_native_pdf::PdfDocument;

const BIG: f32 = 24.0;
const SMALL: f32 = 19.2;

/// Advance widths at 1000 units/em: `**B` in Helvetica, and `B` in Helvetica-Bold.
const INITIAL_REGULAR: f32 = 389.0 + 389.0 + 667.0;
const INITIAL_BOLD: f32 = 722.0;

/// One text run in font `font` set by its text matrix, in a marked-content sequence when `mcid` is given.
fn run(font: &str, x: f32, size: f32, shear: f32, text: &str, mcid: Option<u32>) -> String {
    let body = format!(
        "BT /{font} 1 Tf {size} 0 {:.4} {size} {x:.4} 700 Tm ({text}) Tj ET",
        shear * size
    );
    match mcid {
        Some(id) => format!("/Span <</MCID {id}>> BDC {body} EMC\n"),
        None => format!("{body}\n"),
    }
}

fn title_page(shear: f32, initial_mcid: Option<u32>, rest_mcid: Option<u32>) -> Vec<u8> {
    let x0 = 40.0_f32;
    let x1 = x0 + INITIAL_REGULAR / 1000.0 * BIG;
    let content = format!(
        "{}{}",
        run("F1", x0, BIG, shear, "**B", initial_mcid),
        run("F1", x1, SMALL, shear, "ORDERLAND", rest_mcid)
    );
    build_page(&content)
}

/// A bold one-letter initial in its own sequence, then the rest of the word in the regular font.
fn cross_font_page(shear: f32, rest_size: f32) -> Vec<u8> {
    let x0 = 40.0_f32;
    let x1 = x0 + INITIAL_BOLD / 1000.0 * BIG;
    let content = format!(
        "{}{}",
        run("F2", x0, BIG, shear, "B", Some(0)),
        run("F1", x1, rest_size, shear, "ORDERLAND", Some(1))
    );
    build_page(&content)
}

fn text_of(pdf: Vec<u8>) -> String {
    let doc = PdfDocument::from_bytes(pdf).expect("open");
    doc.extract_text(0).expect("text")
}

fn assert_word_once(text: &str) {
    assert_eq!(
        text.matches("ORDERLAND").count(),
        1,
        "the rest of the word is printed once. Got: {text:?}"
    );
    assert!(
        text.contains("BORDERLAND"),
        "the initial and the rest read as one word. Got: {text:?}"
    );
}

fn assert_title_once(text: &str) {
    assert_word_once(text);
    assert!(
        text.contains("**BORDERLAND"),
        "the title keeps its marker. Got: {text:?}"
    );
}

#[test]
fn test_tagged_upright_title_in_two_sequences_is_printed_once() {
    assert_title_once(&text_of(title_page(0.0, Some(0), Some(1))));
}

#[test]
fn test_tagged_sheared_title_in_two_sequences_is_printed_once() {
    assert_title_once(&text_of(title_page(1.0 / 3.0, Some(0), Some(1))));
}

#[test]
fn test_tagged_title_in_one_sequence_is_printed_once() {
    assert_title_once(&text_of(title_page(0.0, Some(0), Some(0))));
    assert_title_once(&text_of(title_page(1.0 / 3.0, Some(0), Some(0))));
}

#[test]
fn test_untagged_title_is_printed_once() {
    assert_title_once(&text_of(title_page(0.0, None, None)));
    assert_title_once(&text_of(title_page(1.0 / 3.0, None, None)));
}

#[test]
fn test_cross_font_initial_in_another_sequence_is_printed_once() {
    for shear in [0.0, 1.0 / 3.0] {
        for rest_size in [SMALL, BIG] {
            assert_word_once(&text_of(cross_font_page(shear, rest_size)));
        }
    }
}

/// Single-content-stream page writer; the catalog marks the document as tagged.
fn build_page(content: &str) -> Vec<u8> {
    let content = content.as_bytes().to_vec();
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
           /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>"
            .to_vec(),
        [
            format!("<< /Length {} >>\nstream\n", content.len()).into_bytes(),
            content,
            b"\nendstream".to_vec(),
        ]
        .concat(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".to_vec(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    let n = objects.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {n}\n0000000000 65535 f \n").as_bytes());
    for off in &offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {n} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}
