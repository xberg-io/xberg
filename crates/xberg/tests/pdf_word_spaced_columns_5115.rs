#![cfg(feature = "pdf")]

//! Two table columns written in one `TJ` array with word spacing: a `TJ` offset sets the pen back and
//! a widened space carries it to the next column. The columns interleave with those of another array on
//! the same row, so each value must keep its own place (#5115).

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OutputFormat};

const WIDTHS: &str = "352 0 459 818 636 1076 727 269 454 454 636 818 364 454 364 454 636 636 636 636 636 636 636 636 \
     636 636 454 454 818 0 818 545 1000 684 686 698 771 632 575 775 751 421 455 693 557 843 748 787 603 787 695 684 \
     616 732 684 989 685 615 685 0 0 0 0 0 636 601 623 521 623 596 352 623 633 274 344 592 274 973 633 607 623 623 \
     427 521 394 633 592 818 592 592 525";

/// Text matrix origin, `Tc`, `Tw` and `TJ` array of each run.
const RUNS: [(&str, &str, &str, &str); 4] = [
    (
        "462.8407 440.8976",
        ".006",
        "-.0016",
        "(           )-9440.1 (417,)13.7 (295)",
    ),
    (
        "36.122 429.9802",
        ".007",
        "-.0026",
        "(38604)-2561.3 (P)14.4 (a)2.6 (r K)7.4 (s)9.5 (an)10.1 (d)9.5 (r)14.4 (e)11.2 (c)27.1 (r)3.8 (e)12.6 \
         ( A)10.3 (t)9.5 (i)12.6 (o)11.2 (n)9.5 (g)-19227.6 (17,)14.9 (295)",
    ),
    ("292.0853 429.9802", ".0083", "9.0801", "( 38,)16.2 (604)3577 ( 17,)"),
    ("437.4197 429.9763", ".0083", "9.0801", "(295)3576.9 ( 38,)16.1 (604)"),
];

fn table_pdf() -> Vec<u8> {
    let runs: String = RUNS
        .iter()
        .map(|(origin, tc, tw, array)| format!("/F 1 Tf {tc} Tc {tw} Tw 7.08 0 0 7.08 {origin} Tm [{array}] TJ\n"))
        .collect();
    let stream = format!("BT {runs}ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R \
         /Resources << /Font << /F 4 0 R >> >> >>"
            .to_owned(),
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /Sample /Encoding /WinAnsiEncoding \
             /FirstChar 32 /LastChar 122 /Widths [{WIDTHS}] >>"
        ),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
    ];
    let mut out = String::from("%PDF-1.6\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    out.into_bytes()
}

#[test]
fn values_of_word_spaced_columns_stay_whole_and_in_their_columns() {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let document = extract_bytes_document_blocking(&table_pdf(), "application/pdf", &config).expect("synthetic PDF");
    let words: Vec<&str> = document.content.split_whitespace().collect();
    assert_eq!(
        words.join(" "),
        "417,295 38604 Par Ksandrecre Ationg 17,295 38,604 17,295 38,604"
    );
}
