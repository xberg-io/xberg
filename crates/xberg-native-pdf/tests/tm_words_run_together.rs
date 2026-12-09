//! Words that each have their own `Tm` + `Tj` inside one `BT .. ET` text object.
//!
//! The page draws no space character: the words are apart only by the gap between their positions.
//! One text object per word returns the words apart; one text object for the whole page must too.
//! A word set in two pieces that touch (or sit a kerning step apart) stays one word.

use xberg_native_pdf::document::PdfDocument;

const SIZE: f32 = 12.0;

/// Helvetica advance widths for `a` to `z`, in 1/1000 em.
const WIDTHS: [u32; 26] = [
    556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722,
    500, 500, 500,
];

const VOCABULARY: [&str; 8] = [
    "people", "market", "number", "system", "report", "policy", "common", "planning",
];

#[derive(Clone, Copy, PartialEq)]
enum Font {
    /// Standard Helvetica with no `/Widths`.
    Helvetica,
    /// Helvetica with `/Widths` for `a` to `z` and a 278 space.
    HelveticaWidths,
    /// Standard Courier: every glyph advances 0.6 em.
    Courier,
    /// A face that is not a standard one, with no font file: `/Widths` for `a` to `z` as in Helvetica
    /// and the given advance for the space, in 1/1000 em.
    Embedded { space: u32 },
}

impl Font {
    fn advance(self, piece: &str, size: f32) -> f32 {
        match self {
            Font::Courier => piece.len() as f32 * 0.6 * size,
            _ => piece.bytes().map(|c| WIDTHS[(c - b'a') as usize] as f32).sum::<f32>() / 1000.0 * size,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Layout {
    /// One `BT .. ET` for the whole page.
    OneTextObject,
    /// One `BT .. ET` per shown piece.
    TextObjectPerPiece,
}

#[derive(Clone, Copy)]
enum Pieces {
    /// Each word is one `Tm` + `Tj`. The gap between two words is the amount, in em.
    Words,
    /// Each word is two `Tm` + `Tj`. The gap inside a word is the amount, in em; between words it is 0.278 em.
    SplitWords,
    /// Each letter is its own `Tm` + `Tj`. The gap after each glyph is the amount, in em; between words
    /// there is 0.278 em on top of it.
    Letters,
}

/// `scale` is the horizontal scaling in percent (`Tz`): the glyph advances and the em gaps shrink with it.
fn content(pieces: Pieces, amount_em: f32, layout: Layout, font: Font, scale: f32) -> Vec<u8> {
    content_at(SIZE, pieces, amount_em, layout, font, scale)
}

fn content_at(size: f32, pieces: Pieces, amount_em: f32, layout: Layout, font: Font, scale: f32) -> Vec<u8> {
    let h = scale / 100.0;
    let mut ops = vec!["BT".to_string(), format!("/F1 {size} Tf {scale} Tz")];
    for line in 0..3 {
        let y = 720.0 - line as f32 * 24.0;
        let mut x = 72.0f32;
        for word in VOCABULARY {
            let parts: Vec<&str> = match pieces {
                Pieces::Words => vec![word],
                Pieces::SplitWords => vec![&word[..word.len() / 2], &word[word.len() / 2..]],
                Pieces::Letters => (0..word.len()).map(|i| &word[i..=i]).collect(),
            };
            for (j, part) in parts.iter().enumerate() {
                if layout == Layout::TextObjectPerPiece {
                    ops.push(format!("ET BT /F1 {size} Tf {scale} Tz"));
                }
                ops.push(format!("1 0 0 1 {x:.3} {y:.3} Tm ({part}) Tj"));
                x += font.advance(part, size) * h;
                if j + 1 < parts.len() {
                    x += amount_em * size * h;
                }
            }
            x += h * match pieces {
                Pieces::Words => amount_em * size,
                Pieces::SplitWords => 0.278 * size,
                Pieces::Letters => (amount_em + 0.278) * size,
            };
        }
    }
    ops.push("ET".to_string());
    ops.join("\n").into_bytes()
}

/// On each of three lines, a one-letter word and then a word of the vocabulary, each its own `Tm` +
/// `Tj`, the gap between them the amount, in em.
fn lone_letter_content(amount_em: f32, font: Font) -> Vec<u8> {
    let mut ops = vec!["BT".to_string(), format!("/F1 {SIZE} Tf")];
    for (line, word) in VOCABULARY.iter().take(3).enumerate() {
        let y = 720.0 - line as f32 * 24.0;
        ops.push(format!("1 0 0 1 72.000 {y:.3} Tm (a) Tj"));
        let x = 72.0 + font.advance("a", SIZE) + amount_em * SIZE;
        ops.push(format!("1 0 0 1 {x:.3} {y:.3} Tm ({word}) Tj"));
    }
    ops.push("ET".to_string());
    ops.join("\n").into_bytes()
}

fn pdf(content: &[u8], font: Font) -> Vec<u8> {
    let font_dict = match font {
        Font::Helvetica => {
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string()
        }
        Font::Courier => "<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>".to_string(),
        Font::HelveticaWidths => {
            let widths: Vec<String> = (32u32..256)
                .map(|c| match c {
                    97..=122 => WIDTHS[(c - 97) as usize].to_string(),
                    _ => "278".to_string(),
                })
                .collect();
            format!(
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding \
                 /FirstChar 32 /LastChar 255 /Widths [{}] >>",
                widths.join(" ")
            )
        }
        Font::Embedded { space } => {
            let widths: Vec<String> = (32u32..256)
                .map(|c| match c {
                    32 => space.to_string(),
                    97..=122 => WIDTHS[(c - 97) as usize].to_string(),
                    _ => "278".to_string(),
                })
                .collect();
            format!(
                "<< /Type /Font /Subtype /TrueType /BaseFont /QWERTY+TestSans /Encoding /WinAnsiEncoding \
                 /FirstChar 32 /LastChar 255 /Widths [{}] /FontDescriptor 6 0 R >>",
                widths.join(" ")
            )
        }
    };

    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        String::new(),
        font_dict,
    ];
    if matches!(font, Font::Embedded { .. }) {
        objects.push(
            "<< /Type /FontDescriptor /FontName /QWERTY+TestSans /Flags 32 /FontBBox [-200 -250 1200 950] \
             /ItalicAngle 0 /Ascent 900 /Descent -200 /CapHeight 700 /StemV 80 >>"
                .to_string(),
        );
    }
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        if i == 3 {
            out.extend_from_slice(format!("4 0 obj\n<< /Length {} >>\nstream\n", content.len()).as_bytes());
            out.extend_from_slice(content);
            out.extend_from_slice(b"\nendstream\nendobj\n");
        } else {
            out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
        }
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn open(pieces: Pieces, amount_em: f32, layout: Layout, font: Font, scale: f32) -> PdfDocument {
    PdfDocument::from_bytes(pdf(&content(pieces, amount_em, layout, font, scale), font)).expect("open")
}

fn tokens_of(content: &[u8], font: Font) -> Vec<String> {
    let text = PdfDocument::from_bytes(pdf(content, font))
        .expect("open")
        .extract_text(0)
        .expect("extract_text");
    text.split_whitespace().map(str::to_string).collect()
}

fn tokens_at(size: f32, pieces: Pieces, amount_em: f32, layout: Layout, font: Font, scale: f32) -> Vec<String> {
    tokens_of(&content_at(size, pieces, amount_em, layout, font, scale), font)
}

fn tokens(pieces: Pieces, amount_em: f32, layout: Layout, font: Font, scale: f32) -> Vec<String> {
    tokens_at(SIZE, pieces, amount_em, layout, font, scale)
}

fn expected() -> Vec<String> {
    (0..3).flat_map(|_| VOCABULARY.iter().map(|w| w.to_string())).collect()
}

#[test]
fn words_with_their_own_matrix_in_one_text_object_stay_apart() {
    for font in [Font::Helvetica, Font::HelveticaWidths] {
        for gap in [0.278f32, 0.5, 1.0, 2.5] {
            assert_eq!(
                tokens(Pieces::Words, gap, Layout::OneTextObject, font, 100.0),
                expected(),
                "gap {gap} em, widths {}",
                font == Font::HelveticaWidths
            );
        }
    }
}

#[test]
fn words_with_their_own_text_object_stay_apart() {
    for font in [Font::Helvetica, Font::HelveticaWidths] {
        for gap in [0.278f32, 0.5, 1.0, 2.5] {
            assert_eq!(
                tokens(Pieces::Words, gap, Layout::TextObjectPerPiece, font, 100.0),
                expected(),
                "gap {gap} em, widths {}",
                font == Font::HelveticaWidths
            );
        }
    }
}

#[test]
fn a_word_in_two_pieces_with_a_kerning_seam_stays_whole() {
    // A seam as wide as 0.19 em stays inside the word when the pieces share one text object: the
    // cell-seam fixture of `table_cell_word_seam.rs` measures 0.194 em. Pieces in separate text
    // objects meet the span merge instead, which joins them up to 0.1 em.
    let cases = [
        (Layout::OneTextObject, [0.0f32, 0.05, 0.1, 0.15, 0.19]),
        (Layout::TextObjectPerPiece, [0.0f32, 0.05, 0.1, 0.1, 0.1]),
    ];
    for (layout, seams) in cases {
        for font in [Font::Helvetica, Font::HelveticaWidths] {
            for seam in seams {
                assert_eq!(
                    tokens(Pieces::SplitWords, seam, layout, font, 100.0),
                    expected(),
                    "seam {seam} em, widths {}",
                    font == Font::HelveticaWidths
                );
            }
        }
    }
}

/// The word space follows the horizontal scaling (`Tz`). Under `Tz 50` words 0.6 em apart are two
/// word spaces apart and still split. Under `Tz 150` a seam of 0.2 em is 3.6 pt, wider than
/// the 2.8 pt that an unscaled word space would allow, and still stays in the word.
#[test]
fn the_word_gap_follows_the_horizontal_scaling() {
    assert_eq!(
        tokens(Pieces::Words, 0.6, Layout::OneTextObject, Font::Helvetica, 50.0),
        expected()
    );
    assert_eq!(
        tokens(Pieces::SplitWords, 0.2, Layout::OneTextObject, Font::Helvetica, 150.0),
        expected()
    );
}

/// A fixed-pitch run keeps its own word-gap rule: the words stay in one run, with the space inside it.
#[test]
fn fixed_pitch_words_stay_in_one_run_per_line() {
    let doc = open(Pieces::Words, 1.0, Layout::OneTextObject, Font::Courier, 100.0);
    let spans = doc.extract_spans(0).expect("spans");
    assert_eq!(
        spans.len(),
        3,
        "one span per line: {:?}",
        spans.iter().map(|s| &s.text).collect::<Vec<_>>()
    );
    assert!(spans.iter().all(|s| s.text.trim() == VOCABULARY.join(" ")), "{spans:?}");
}

/// A run that already ends in a space needs no break: the next word joins the run.
#[test]
fn a_run_that_ends_in_a_space_takes_the_next_word_into_the_run() {
    let content = format!(
        "BT /F1 {SIZE} Tf\n1 0 0 1 72 700 Tm (people ) Tj\n1 0 0 1 {x:.3} 700 Tm (market) Tj\nET",
        x = 72.0 + Font::Helvetica.advance("people", SIZE) + 0.278 * SIZE + SIZE
    );
    let doc = PdfDocument::from_bytes(pdf(content.as_bytes(), Font::Helvetica)).expect("open");
    let spans = doc.extract_spans(0).expect("spans");
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(spans[0].text, "people market");
}

/// A rotated run keeps its old path, not fixed here (#3668): the word gap is read along the page's
/// horizontal axis, so a run turned by 5 degrees stays one span.
#[test]
fn a_rotated_run_keeps_its_old_path() {
    let (c, s) = (5.0f32.to_radians().cos(), 5.0f32.to_radians().sin());
    let along = Font::Helvetica.advance("people", SIZE) + SIZE;
    let content = format!(
        "BT /F1 {SIZE} Tf\n{c} {s} {ns} {c} 72 700 Tm (people) Tj\n{c} {s} {ns} {c} {x:.3} {y:.3} Tm (market) Tj\nET",
        ns = -s,
        x = 72.0 + along * c,
        y = 700.0 + along * s
    );
    let doc = PdfDocument::from_bytes(pdf(content.as_bytes(), Font::Helvetica)).expect("open");
    let spans = doc.extract_spans(0).expect("spans");
    assert_eq!(
        spans.len(),
        1,
        "{:?}",
        spans.iter().map(|s| &s.text).collect::<Vec<_>>()
    );
}

/// The page of a vertical font (Identity-V) that shows `content`, with the glyphs A and B at codes 1 and 2.
fn vertical_pdf(content: &[u8]) -> Vec<u8> {
    let cmap = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
        /CMapName /T def /CMapType 2 def 1 begincodespacerange <0000> <FFFF> endcodespacerange\n\
        2 beginbfchar <0001> <0041> <0002> <0042> endbfchar endcmap CMapName currentdict /CMap defineresource pop end end";
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let bodies: [Vec<u8>; 7] = [
        b"1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n".to_vec(),
        b"2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n".to_vec(),
        b"3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R \
          /Resources << /Font << /F1 5 0 R >> >> >> endobj\n"
            .to_vec(),
        [
            format!("4 0 obj << /Length {} >> stream\n", content.len()).as_bytes(),
            content,
            b"\nendstream\nendobj\n",
        ]
        .concat(),
        b"5 0 obj << /Type /Font /Subtype /Type0 /BaseFont /TestFont /Encoding /Identity-V \
          /DescendantFonts [6 0 R] /ToUnicode 7 0 R >> endobj\n"
            .to_vec(),
        b"6 0 obj << /Type /Font /Subtype /CIDFontType2 /BaseFont /TestFont \
          /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
          /DW 1000 /DW2 [880 -1000] >> endobj\n"
            .to_vec(),
        [
            format!("7 0 obj << /Length {} >> stream\n", cmap.len()).as_bytes(),
            cmap,
            b"\nendstream\nendobj\n",
        ]
        .concat(),
    ];
    for body in &bodies {
        offsets.push(pdf.len());
        pdf.extend_from_slice(body);
    }
    let xref = pdf.len();
    pdf.extend_from_slice(b"xref\n0 8\n0000000000 65535 f \n");
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer << /Size 8 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

/// A vertical run keeps its old path: two glyphs of a vertical font on one baseline stay in one span.
#[test]
fn a_vertical_run_keeps_its_old_path() {
    let content = b"BT /F1 12 Tf 1 0 0 1 100 700 Tm <0001> Tj 1 0 0 1 300 700 Tm <0002> Tj ET";
    let doc = PdfDocument::from_bytes(vertical_pdf(content)).expect("open");
    let spans = doc.extract_spans(0).expect("spans");
    assert!(spans.iter().all(|s| s.wmode == 1), "{spans:?}");
    assert_eq!(
        spans.len(),
        1,
        "{:?}",
        spans.iter().map(|s| &s.text).collect::<Vec<_>>()
    );
}

/// Faces that declare their space in `/Widths` and carry no font file, as a subset font does.
const EMBEDDED_FACES: [(&str, Font); 3] = [
    ("declared space 170", Font::Embedded { space: 170 }),
    ("declared space 250", Font::Embedded { space: 250 }),
    ("declared space 318", Font::Embedded { space: 318 }),
];

/// A word set in pieces, with a seam of 0.15 to 0.22 em at 9 pt, stays whole in a face that declares a
/// narrow space: the bound is the word space of any face, never less than 278 (1/1000 em).
#[test]
fn a_word_in_pieces_stays_whole_in_a_face_that_declares_a_narrow_space() {
    for (name, font) in EMBEDDED_FACES {
        for seam in [0.15f32, 0.194, 0.22] {
            assert_eq!(
                tokens_at(9.0, Pieces::SplitWords, seam, Layout::OneTextObject, font, 100.0),
                expected(),
                "{name}, seam {seam} em"
            );
        }
    }
}

/// A word placed glyph by glyph, each letter with its own `Tm`, stays whole at an even gap of 0.25 em
/// or more, and the words of the line still come apart at the word space on top of that gap.
#[test]
fn a_word_placed_glyph_by_glyph_stays_whole_and_the_words_part() {
    let faces = [("Helvetica", Font::Helvetica), EMBEDDED_FACES[0], EMBEDDED_FACES[2]];
    for (name, font) in faces {
        for tracking in [0.25f32, 0.30, 0.40] {
            assert_eq!(
                tokens_at(10.0, Pieces::Letters, tracking, Layout::OneTextObject, font, 100.0),
                expected(),
                "{name}, tracking {tracking} em"
            );
        }
    }
}

/// The bound, from both sides. Words placed one by one stay in one run 0.230 em apart and part at
/// 0.245 em in a face whose space is 278 or narrower (0.85 of 278 is 0.236); in a face that declares
/// 318 they stay in one run at 0.262 em and part at 0.280 em (0.85 of 318 is 0.270).
#[test]
fn a_gap_just_under_the_bound_keeps_the_run_and_just_over_it_parts_the_words() {
    let joined: Vec<String> = (0..3).map(|_| VOCABULARY.concat()).collect();
    let cases = [
        ("Helvetica", Font::Helvetica, 0.230f32, 0.245f32),
        ("declared space 170", EMBEDDED_FACES[0].1, 0.230, 0.245),
        ("declared space 318", EMBEDDED_FACES[2].1, 0.262, 0.280),
    ];
    for (name, font, under, over) in cases {
        assert_eq!(
            tokens_at(10.0, Pieces::Words, under, Layout::OneTextObject, font, 100.0),
            joined,
            "{name}, gap {under} em"
        );
        assert_eq!(
            tokens_at(10.0, Pieces::Words, over, Layout::OneTextObject, font, 100.0),
            expected(),
            "{name}, gap {over} em"
        );
    }
}

/// A one-letter word ends its run only at a gap of one and a half word spaces (0.417 em): a word
/// placed glyph by glyph shows its first letter alone. From 0.5 em the two words come apart.
#[test]
fn a_one_letter_word_before_a_word_parts_at_over_one_and_a_half_word_spaces() {
    let want: Vec<String> = VOCABULARY
        .iter()
        .take(3)
        .flat_map(|word| ["a".to_string(), word.to_string()])
        .collect();
    for gap in [0.5f32, 0.6, 1.0, 1.67] {
        assert_eq!(
            tokens_of(&lone_letter_content(gap, Font::Helvetica), Font::Helvetica),
            want,
            "gap {gap} em"
        );
    }
}
