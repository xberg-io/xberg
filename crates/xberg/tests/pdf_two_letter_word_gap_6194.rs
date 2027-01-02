//! The generator of #6194 through the public Plain output and through native extraction: one string holds
//! the end of a word and the start of the next, and `Tc` makes the gap between them.
#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, OutputFormat};

const PAIRS: [(&str, &str); 6] = [
    ("garden", "gate"),
    ("river", "bank"),
    ("paper", "boats"),
    ("seven", "horses"),
    ("evening", "lamps"),
    ("north", "wall"),
];

const SAME_SCALE: &[f32] = &[10.0];
const CHANGING_SCALE: &[f32] = &[8.2, 9.0, 7.6, 8.7, 8.0];

/// Advance widths of Times-Roman, in thousandths of an em.
fn width(letter: char) -> f32 {
    let units = match letter {
        'i' | 'l' | 't' => 278,
        'r' => 333,
        's' => 389,
        'a' | 'e' => 444,
        'w' => 722,
        'm' => 778,
        _ => 500,
    };
    units as f32 / 1000.0
}

/// The content stream of the issue's `gen.py`. `together` puts the letters at a word gap into one string;
/// otherwise every letter is its own string and the pen moves over the gap.
fn generator_stream(together: bool, scales: &[f32], gap_em: f32) -> String {
    let mut content = String::from("BT\n/F1 1 Tf\n");
    for (row, (first, second)) in PAIRS.iter().enumerate() {
        let text = format!("{first}{second}");
        let (mut x, mut start, mut shown) = (72.0, 0, 0);
        while start < text.len() {
            let scale = scales[shown % scales.len()];
            let at_gap = start == first.len() - 1;
            let count = if at_gap && together { 2 } else { 1 };
            let string = &text[start..start + count];
            let spacing = if count == 2 { gap_em } else { 0.0 };
            let y = 700 - 30 * row;
            content.push_str(&format!(
                "{scale:.2} 0 0 10 {x:.2} {y} Tm {spacing:.2} Tc ({string}) Tj\n"
            ));
            x += (string.chars().map(width).sum::<f32>() + if at_gap { gap_em } else { 0.0 }) * scale;
            start += count;
            shown += 1;
        }
    }
    content + "ET"
}

/// A page with `content`, Times-Roman as `F1` and Symbol as `F4`.
fn pdf(content: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R /F4 6 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Symbol >>".to_string(),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = pdf.len();
    pdf.push_str("xref\n0 7\n0000000000 65535 f \n");
    for offset in offsets {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    ));
    pdf.into_bytes()
}

/// The lines of text that the public Plain output and native extraction give for `content`.
fn lines(content: &str) -> [(&'static str, Vec<String>); 2] {
    let bytes = pdf(content);
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Plain,
        ..Default::default()
    };
    let plain = extract_bytes_document_blocking(&bytes, "application/pdf", &config)
        .unwrap()
        .content;
    let native = xberg_native_pdf::PdfDocument::from_bytes(bytes)
        .unwrap()
        .extract_text(0)
        .unwrap();
    [("plain", plain), ("native", native)].map(|(path, text)| {
        let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
        (path, lines.map(String::from).collect())
    })
}

#[test]
fn the_four_reported_files_split_only_at_their_word_gaps() {
    for (together, scales, gap, separator) in [
        (true, CHANGING_SCALE, 0.36, " "),
        (true, SAME_SCALE, 0.36, " "),
        (false, CHANGING_SCALE, 0.36, " "),
        (true, SAME_SCALE, 0.1, ""),
    ] {
        let expected = PAIRS.map(|(first, second)| format!("{first}{separator}{second}"));
        for (path, lines) in lines(&generator_stream(together, scales, gap)) {
            assert_eq!(lines, expected, "{path}: together {together}, {scales:?}, gap {gap} em");
        }
    }
}

/// `∆α = δ` as NASA report 20040081236 sets it on page 28: one string holds `α` and `δ`, its spacing is the
/// room for the `=`, and the `=` is drawn there next. That room is no word gap.
#[test]
fn the_room_for_a_sign_inside_a_formula_is_no_word_gap() {
    let formula = "BT /F4 1 Tf 10 0 0 10 404.9687 239 Tm (D) Tj 10 0 2.2 10 411.0625 239 Tm 1.1065 Tc (ad) Tj \
                   10 0 0 10 420.8437 239 Tm 0 Tc (=) Tj ET";
    let [(_, plain), (_, native)] = lines(formula);
    assert_eq!(plain, ["\u{394}αδ="]);
    // Native extraction puts a space before the `=`, a run of its own, as it did before #6194. ~keep
    assert_eq!(native, ["\u{394}αδ ="]);
}
