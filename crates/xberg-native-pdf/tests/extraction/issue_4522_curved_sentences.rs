//! #4522: five concentric sentences, each glyph with its own text matrix.
//! The issue's generator uses Helvetica, fixed 0.52-em placement and omitted
//! space glyphs. The controls separate whole-string extraction from a single
//! curved word with exact Courier pen advances.

use xberg_native_pdf::PdfDocument;

const SENTENCES: [&str; 5] = [
    "the river bend near the old mill road",
    "north gate opens toward the market square",
    "winter garden path leads past the station",
    "small bridge crosses the eastern canal here",
    "library hall stands beside the quiet harbor",
];

fn pdf(content: &str, font: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!("<< /Type /Font /Subtype /Type1 /BaseFont /{font} >>"),
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    bytes
}

// Mirrors the issue's generator, including the absence of space glyphs and
// rounding of the matrices and coordinates.
fn concentric_sentences() -> Vec<u8> {
    concentric_sentences_with_marked_content(false)
}

fn concentric_sentences_with_marked_content(marked: bool) -> Vec<u8> {
    let mut ops = String::new();
    for (k, sentence) in SENTENCES.iter().enumerate() {
        push_arc(&mut ops, sentence, 150.0 + k as f64 * 30.0);
    }
    if marked {
        ops = format!("/Span << /MCID 0 >> BDC\n{ops}EMC\n");
    }
    pdf(&ops, "Helvetica")
}

fn push_arc(ops: &mut String, sentence: &str, radius: f64) {
    let size = 12.0_f64;
    let advance = 0.52 * size;
    let mut theta = std::f64::consts::FRAC_PI_2 + sentence.len() as f64 * advance / (2.0 * radius);
    for ch in sentence.chars() {
        if ch != ' ' {
            let x = 306.0 + radius * theta.cos();
            let y = 80.0 + radius * theta.sin();
            let rot = theta - std::f64::consts::FRAC_PI_2;
            let (sin, cos) = rot.sin_cos();
            ops.push_str(&format!(
                "BT /F1 {size:.1} Tf {cos:.4} {sin:.4} {:.4} {cos:.4} {x:.2} {y:.2} Tm ({ch}) Tj ET\n",
                -sin
            ));
        }
        theta -= advance / radius;
    }
}

fn extract(bytes: Vec<u8>) -> String {
    PdfDocument::from_bytes(bytes)
        .expect("parse synthetic PDF")
        .extract_text(0)
        .expect("extract page")
}

#[test]
fn issue_4522_concentric_sentences_keep_words_and_line_order() {
    let text = extract(concentric_sentences());
    let lines: Vec<String> = text
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect();
    // Require each full sentence exactly once and in the visual top-to-bottom
    // order, so a bag of recovered words or a single interleaved line cannot pass.
    let mut previous = None;
    for sentence in SENTENCES.iter().rev() {
        let matches: Vec<_> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.as_str() == *sentence)
            .collect();
        assert_eq!(matches.len(), 1, "missing or repeated sentence {sentence:?}: {text:?}");
        let index = matches[0].0;
        if let Some(last) = previous {
            assert!(index > last, "sentence order changed: {text:?}");
        }
        previous = Some(index);
    }
}

#[test]
fn issue_4522_straight_whole_shows_control() {
    let mut ops = String::new();
    for (index, sentence) in SENTENCES.iter().enumerate() {
        let y = 700 - 30 * index;
        ops.push_str(&format!("BT /F1 12 Tf 1 0 0 1 72 {y} Tm ({sentence}) Tj ET\n"));
    }
    let text = extract(pdf(&ops, "Helvetica"));
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let expected = SENTENCES.join(" ");
    assert_eq!(normalized, expected, "{text:?}");
}

#[test]
fn issue_4522_single_curved_word_with_exact_pen_control() {
    // Same geometry as the existing HILLTOP unit regression, with Courier's
    // six-point advance and a gradually turning matrix for each glyph.
    let (mut x, mut y) = (200.0_f64, 500.0_f64);
    let mut ops = String::new();
    for (index, ch) in "HILLTOP".chars().enumerate() {
        let (sin, cos) = (6.0 * (index as f64 - 3.0)).to_radians().sin_cos();
        ops.push_str(&format!(
            "BT /F1 10 Tf {cos:.4} {sin:.4} {:.4} {cos:.4} {x:.2} {y:.2} Tm ({ch}) Tj ET\n",
            -sin
        ));
        x += 6.0 * cos;
        y += 6.0 * sin;
    }
    let text = extract(pdf(&ops, "Courier"));
    assert_eq!(text.trim(), "HILLTOP", "{text:?}");
}

#[test]
fn issue_4522_curved_span_keeps_original_glyph_frames() {
    let doc = PdfDocument::from_bytes(concentric_sentences()).expect("parse synthetic PDF");
    let raw = doc.extract_chars(0).expect("extract original glyphs");
    let spans = doc.extract_spans(0).expect("extract recovered spans");
    for sentence in SENTENCES {
        let span = spans
            .iter()
            .find(|span| span.text == sentence)
            .expect("recovered sentence");
        let glyphs: Vec<_> = span
            .to_chars()
            .into_iter()
            .filter(|glyph| !glyph.char.is_whitespace())
            .collect();
        assert_eq!(glyphs.len(), sentence.chars().filter(|c| !c.is_whitespace()).count());
        for glyph in &glyphs {
            // The raw character API exposes the original text-matrix origin
            // and angle. Match by character and x before checking y and angle.
            let original = raw
                .iter()
                .filter(|original| original.char == glyph.char && (original.origin_x - glyph.origin_x).abs() < 0.05)
                .min_by(|a, b| {
                    (a.origin_y - glyph.origin_y)
                        .abs()
                        .total_cmp(&(b.origin_y - glyph.origin_y).abs())
                })
                .expect("original glyph at recovered x");
            assert!(
                (original.origin_y - glyph.origin_y).abs() < 0.05,
                "{glyph:?} vs {original:?}"
            );
            // Span extraction snaps angles within five degrees of horizontal;
            // the raw character API retains the text matrix's exact angle.
            let expected_angle = if original.rotation_degrees.abs() <= 5.0 {
                0.0
            } else {
                original.rotation_degrees
            };
            assert!(
                (expected_angle - glyph.rotation_degrees).abs() < 0.1,
                "{glyph:?} vs {original:?}"
            );
        }
        let first = glyphs.first().expect("nonempty sentence");
        let last = glyphs.last().expect("nonempty sentence");
        assert!((first.rotation_degrees - last.rotation_degrees).abs() > 20.0);
    }
}

#[test]
fn issue_4522_marked_content_keeps_existing_span_path() {
    // MCIDs are present before curved recovery and may later identify tagged
    // table cells. Do not synthesize geometry that the cell conversion loses.
    let doc = PdfDocument::from_bytes(concentric_sentences_with_marked_content(true)).expect("parse marked PDF");
    let spans = doc.extract_spans(0).expect("extract marked spans");
    assert!(spans.iter().any(|span| span.mcid == Some(0)));
    assert!(
        spans
            .iter()
            .filter(|span| span.mcid == Some(0))
            .all(|span| span.glyph_geometry.is_none())
    );
}
#[test]
fn issue_4522_straight_amount_under_arc_keeps_its_own_line() {
    let mut ops = String::new();
    push_arc(&mut ops, SENTENCES[1], 150.0);
    ops.push_str("BT /F1 11 Tf 1 0 0 1 284 211.62 Tm (1,204.50) Tj ET\n");
    let doc = PdfDocument::from_bytes(pdf(&ops, "Helvetica")).expect("parse synthetic PDF");
    let spans = doc.extract_spans(0).expect("extract spans");
    assert!(spans.iter().all(|span| span.glyph_geometry.is_none()));
    let text = doc.extract_text(0).expect("extract plain text");
    assert_eq!(text.lines().filter(|line| line.trim() == "1,204.50").count(), 1);
}

#[test]
fn issue_4522_straight_table_under_arc_keeps_its_cells() {
    let mut ops = String::new();
    push_arc(&mut ops, SENTENCES[1], 150.0);
    for x in [270, 306, 342] {
        ops.push_str(&format!("0.7 w {x} 187 m {x} 223 l S\n"));
    }
    for y in [187, 205, 223] {
        ops.push_str(&format!("0.7 w 270 {y} m 342 {y} l S\n"));
    }
    ops.push_str("BT /F1 9 Tf\n");
    for (x, y, text) in [
        (273, 212, "Item"),
        (309, 212, "Count"),
        (273, 194, "Pens"),
        (309, 194, "120"),
    ] {
        ops.push_str(&format!("1 0 0 1 {x} {y} Tm ({text}) Tj\n"));
    }
    ops.push_str("ET\n");
    let doc = PdfDocument::from_bytes(pdf(&ops, "Helvetica")).expect("parse synthetic PDF");
    let spans = doc.extract_spans(0).expect("extract spans");
    assert!(spans.iter().all(|span| span.glyph_geometry.is_none()));
    let tables = doc.extract_tables(0).expect("extract tables");
    let cells: Vec<_> = tables
        .iter()
        .flat_map(|table| &table.rows)
        .flat_map(|row| &row.cells)
        .map(|cell| cell.text.trim())
        .collect();
    assert_eq!(cells, ["Item", "Count", "Pens", "120"]);
}
