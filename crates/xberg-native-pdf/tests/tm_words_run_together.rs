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

/// Helvetica advance widths for `A` to `Z`, in 1/1000 em.
const UPPER_WIDTHS: [u32; 26] = [
    667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944,
    667, 667, 611,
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
    /// A Type3 face with the font matrix `[matrix 0 0 matrix 0 0]`: Helvetica's advances and the given space,
    /// in 1/1000 em, in glyph space, so that a glyph advances as in Helvetica. Each glyph is a filled box.
    Type3 { matrix: f32, space: u32 },
    /// Helvetica with a `/ToUnicode` map that shows the codes `a` to `z` as the given letters of a script and
    /// the codes `A` to `Z` as themselves. Advances and the word space are Helvetica's.
    Script { codes: [u32; 26] },
}

impl Font {
    fn advance(self, piece: &str, size: f32) -> f32 {
        match self {
            Font::Courier => piece.len() as f32 * 0.6 * size,
            _ => {
                let width = |c: u8| match c {
                    b'A'..=b'Z' => UPPER_WIDTHS[(c - b'A') as usize],
                    _ => WIDTHS[(c - b'a') as usize],
                };
                piece.bytes().map(|c| width(c) as f32).sum::<f32>() / 1000.0 * size
            }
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
/// `Tj`, the gap between them the amount, in em. `show` is the show operation, with `{word}` for the
/// word.
fn lone_letter_content(amount_em: f32, font: Font, show: &str) -> Vec<u8> {
    let mut ops = vec!["BT".to_string(), format!("/F1 {SIZE} Tf")];
    for (line, word) in VOCABULARY.iter().take(3).enumerate() {
        let y = 720.0 - line as f32 * 24.0;
        ops.push(format!("1 0 0 1 72.000 {y:.3} Tm (a) Tj"));
        let x = 72.0 + font.advance("a", SIZE) + amount_em * SIZE;
        ops.push(format!("1 0 0 1 {x:.3} {y:.3} Tm {}", show.replace("{word}", word)));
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
        Font::Script { .. } => "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 6 0 R >>".to_string(),
        Font::Type3 { matrix, space } => {
            let scale = 0.001 / matrix;
            let widths: Vec<String> = (32u32..123)
                .map(|c| match c {
                    97..=122 => (WIDTHS[(c - 97) as usize] as f32 * scale).to_string(),
                    _ => (space as f32 * scale).to_string(),
                })
                .collect();
            let procs: String = (0..26u8)
                .map(|i| format!("/{} {} 0 R ", (b'a' + i) as char, 6 + i))
                .collect();
            let names: Vec<String> = (b'a'..=b'z').map(|c| format!("/{}", c as char)).collect();
            format!(
                "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 {b} {b}] /FontMatrix [{matrix} 0 0 {matrix} 0 0] \
                 /CharProcs << {procs}>> /Encoding << /Type /Encoding /Differences [32 /space 97 {}] >> \
                 /FirstChar 32 /LastChar 122 /Widths [{}] >>",
                names.join(" "),
                widths.join(" "),
                b = 700.0 * scale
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
    if let Font::Script { codes } = font {
        let lower = codes.iter().enumerate().map(|(i, code)| (97 + i as u32, *code));
        let upper = (0..26u32).map(|i| (65 + i, 65 + i));
        let pairs: String = lower
            .chain(upper)
            .map(|(from, to)| {
                // A code past the BMP maps to its UTF-16 surrogate pair. ~keep
                let units: String = char::from_u32(to)
                    .expect("a scalar value")
                    .encode_utf16(&mut [0; 2])
                    .iter()
                    .map(|unit| format!("{unit:04X}"))
                    .collect();
                format!("<{from:02X}> <{units}>\n")
            })
            .collect();
        let cmap = format!(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /Adobe-Identity-UCS def \
             /CMapType 2 def\n1 begincodespacerange <00> <FF> endcodespacerange\n52 beginbfchar\n{pairs}endbfchar\n\
             endcmap CMapName currentdict /CMap defineresource pop end end"
        );
        objects.push(format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()));
    }
    if let Font::Type3 { matrix, .. } = font {
        let scale = 0.001 / matrix;
        for width in WIDTHS {
            let w = width as f32 * scale;
            let body = format!(
                "{w} 0 d0\n{} 0 {} {} re f",
                40.0 * scale,
                (w - 80.0 * scale).max(10.0f32.min(w / 2.0)),
                600.0 * scale
            );
            objects.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
        }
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

/// Under `Tz 50` words 0.6 em apart are 2.16 scaled word spaces apart and still split. Under `Tz 150` a seam
/// of 0.2 em is 3.6 pt, wider than the 2.8 pt that an unscaled word space would allow, and still stays in the
/// word.
#[test]
fn words_2_16_word_spaces_apart_part_under_tz_50_and_a_seam_stays_whole_under_tz_150() {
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

/// A one-letter word before a word whose first letter is its own show: the jump after that letter is
/// not the gap after the one-letter word, so the two words come apart. The word's span starts at its
/// first letter and is as wide as its letters.
#[test]
fn a_one_letter_word_before_a_word_shown_in_pieces_parts() {
    let want: Vec<String> = VOCABULARY
        .iter()
        .take(3)
        .flat_map(|word| ["a".to_string(), word.to_string()])
        .collect();
    for gap in [0.5f32, 0.6, 1.0, 1.67] {
        let mut ops = vec!["BT".to_string(), format!("/F1 {SIZE} Tf")];
        for (line, word) in VOCABULARY.iter().take(3).enumerate() {
            let y = 720.0 - line as f32 * 24.0;
            ops.push(format!("1 0 0 1 72.000 {y:.3} Tm (a) Tj"));
            let x = 72.0 + Font::Helvetica.advance("a", SIZE) + gap * SIZE;
            let (head, tail) = word.split_at(1);
            ops.push(format!("1 0 0 1 {x:.3} {y:.3} Tm ({head}) Tj"));
            let x = x + Font::Helvetica.advance(head, SIZE);
            ops.push(format!("1 0 0 1 {x:.3} {y:.3} Tm ({tail}) Tj"));
        }
        ops.push("ET".to_string());
        let content = ops.join("\n").into_bytes();
        assert_eq!(tokens_of(&content, Font::Helvetica), want, "gap {gap} em");
        let spans = PdfDocument::from_bytes(pdf(&content, Font::Helvetica))
            .expect("open")
            .extract_spans(0)
            .expect("extract_spans");
        let x = 72.0 + Font::Helvetica.advance("a", SIZE) + gap * SIZE;
        for word in VOCABULARY.iter().take(3) {
            let span = spans
                .iter()
                .find(|span| span.text.trim() == *word)
                .unwrap_or_else(|| panic!("gap {gap} em: no span {word}"));
            let (at, width) = (span.bbox.x, span.bbox.width);
            assert!(
                (at - x).abs() < 0.05 && (width - Font::Helvetica.advance(word, SIZE)).abs() < 0.05,
                "gap {gap} em, {word}: x {at}, width {width}"
            );
        }
    }
}

/// A one-letter word before a word placed letter by letter: the jump after the word's first letter
/// parts the two words, and the gap after the one-letter word leaves the word's placement gap, so the
/// word still comes apart from the word after it.
#[test]
fn a_one_letter_word_before_a_word_placed_letter_by_letter_parts_from_both_neighbours() {
    let lines: Vec<Vec<Vec<String>>> = VOCABULARY
        .chunks(2)
        .take(3)
        .map(|pair| vec![vec!["a".to_string()], letters(pair[0]), letters(pair[1])])
        .collect();
    for over in [1.0f32, 1.67] {
        let content = pieces_content(
            10.0,
            &lines,
            |_, piece| if piece == 0 { over - 0.278 } else { 0.25 },
            Font::Helvetica,
        );
        assert_eq!(tokens_of(&content, Font::Helvetica), drawn(&lines), "gap {over} em");
    }
}

/// A letter and then pieces of two letters, all at one even gap: a show of more than one glyph after
/// the letter's gap, as a string or as a `TJ` array, ends the letter's run, so the letter does not
/// join the pieces as a word placed letter by letter, and the pieces part at that gap.
#[test]
fn a_letter_before_pieces_of_two_letters_at_the_same_gap_ends_at_its_letter() {
    let lines: Vec<Vec<Vec<String>>> = VOCABULARY
        .iter()
        .take(3)
        .map(|word| {
            let pieces = word
                .as_bytes()
                .chunks(2)
                .map(|piece| String::from_utf8_lossy(piece).into_owned());
            vec![std::iter::once("a".to_string()).chain(pieces).collect()]
        })
        .collect();
    let want: Vec<String> = lines.iter().flatten().flatten().cloned().collect();
    for gap in [0.5f32, 1.0] {
        let strings = String::from_utf8(pieces_content(10.0, &lines, |_, _| gap, Font::Helvetica)).expect("utf-8");
        let arrays = strings.replace("Tm (", "Tm [(").replace(") Tj", ")] TJ");
        for (show, content) in [("Tj", strings), ("TJ", arrays)] {
            assert_eq!(
                tokens_of(content.as_bytes(), Font::Helvetica),
                want,
                "gap {gap} em, {show}"
            );
        }
    }
}

/// A row of one-letter words at an even gap, as one-letter table cells leave, is drawn by the same
/// operators as a word placed letter by letter at that tracking, so it stays in one run, as before.
/// Past the column gap of three em the cells come apart, as before.
#[test]
fn one_letter_cells_at_an_even_gap_stay_in_one_run_up_to_the_column_gap() {
    let rows = ["abcdefgh", "ijklmnop"];
    let lines: Vec<Vec<Vec<String>>> = rows
        .iter()
        .map(|row| letters(row).into_iter().map(|letter| vec![letter]).collect())
        .collect();
    for gap in [1.2f32, 2.0] {
        let content = pieces_content(10.0, &lines, |_, _| gap - 0.278, Font::Helvetica);
        assert_eq!(tokens_of(&content, Font::Helvetica), rows, "gap {gap} em");
    }
    let content = pieces_content(10.0, &lines, |_, _| 3.2 - 0.278, Font::Helvetica);
    assert_eq!(tokens_of(&content, Font::Helvetica), drawn(&lines), "gap 3.2 em");
}

/// A word placed letter by letter stays whole at every even gap up to the column gap, and the words
/// of its line part at the word space on top of that gap: the gap after the first letter is the
/// tracking of the word, however wide. Under `Tz 50` a gap of 1.20 em of the scaled glyphs is 4.3
/// scaled word spaces.
#[test]
fn a_word_placed_letter_by_letter_stays_whole_at_every_gap_up_to_the_column_gap() {
    let lines = pairs(|_, word| letters(word));
    for tracking in [0.80f32, 1.15, 1.50, 2.00] {
        let content = pieces_content(10.0, &lines, |_, _| tracking, Font::Helvetica);
        assert_eq!(
            tokens_of(&content, Font::Helvetica),
            drawn(&lines),
            "tracking {tracking} em"
        );
    }
    // One word a line: two words 2.9 em apart are read as two columns. ~keep
    let lines: Vec<Vec<Vec<String>>> = VOCABULARY.iter().take(3).map(|word| vec![letters(word)]).collect();
    let content = pieces_content(10.0, &lines, |_, _| 2.60, Font::Helvetica);
    assert_eq!(tokens_of(&content, Font::Helvetica), drawn(&lines), "tracking 2.6 em");
    assert_eq!(
        tokens_at(
            10.0,
            Pieces::Letters,
            1.20,
            Layout::OneTextObject,
            Font::Helvetica,
            50.0
        ),
        expected(),
        "Tz 50, tracking 1.20 em"
    );
}

/// A two-letter word placed letter by letter stays whole: with no jump after its second letter, nothing
/// shows that the gap after the first is wider than the tracking of the word.
#[test]
fn a_two_letter_word_placed_letter_by_letter_stays_whole() {
    let words = ["of", "to", "in"];
    let lines: Vec<Vec<Vec<String>>> = words.iter().map(|word| vec![letters(word)]).collect();
    for tracking in [0.30f32, 0.50, 0.60, 0.80, 1.00, 2.00] {
        let content = pieces_content(10.0, &lines, |_, _| tracking, Font::Helvetica);
        assert_eq!(tokens_of(&content, Font::Helvetica), words, "tracking {tracking} em");
    }
}

/// A tracked line of two-letter words: the wider jump after the second letter of a word is the word
/// gap, so the words part there and each stays whole.
#[test]
fn a_tracked_line_of_two_letter_words_parts_at_its_word_gaps() {
    let words = ["to", "be", "or", "not", "people"];
    let lines: Vec<Vec<Vec<String>>> = vec![words.iter().map(|word| letters(word)).collect(); 3];
    for tracking in [0.30f32, 0.50, 0.80] {
        let content = pieces_content(10.0, &lines, |_, _| tracking, Font::Helvetica);
        assert_eq!(
            tokens_of(&content, Font::Helvetica),
            drawn(&lines),
            "tracking {tracking} em"
        );
    }
}

/// A word placed glyph by glyph, each letter with its own `Tm`, stays whole at an even gap of 0.25 em
/// to 0.60 em, and the words of the line still come apart at the word space on top of that gap. From
/// 0.50 em the gap after the first letter is one and a half word spaces or more: the one-glyph show
/// after it and the even jump after that keep the letter in the word.
#[test]
fn a_word_placed_glyph_by_glyph_stays_whole_and_the_words_part() {
    let faces = [("Helvetica", Font::Helvetica), EMBEDDED_FACES[0], EMBEDDED_FACES[2]];
    for (name, font) in faces {
        // At 0.80 em the line of eight words runs past the right edge of the page. ~keep
        for tracking in [0.25f32, 0.30, 0.40, 0.50, 0.60] {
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
/// placed glyph by glyph shows its first letter alone. From 0.5 em the two words come apart, whether
/// the word after the gap is a string, a `TJ` array or an array that starts with a word-gap offset, and
/// the one-letter word is its own span, as wide as its letter.
#[test]
fn a_one_letter_word_before_a_word_parts_at_over_one_and_a_half_word_spaces() {
    let want: Vec<String> = VOCABULARY
        .iter()
        .take(3)
        .flat_map(|word| ["a".to_string(), word.to_string()])
        .collect();
    let letter = Font::Helvetica.advance("a", SIZE);
    for show in ["({word}) Tj", "[({word})] TJ", "[-300 ({word})] TJ"] {
        for gap in [0.5f32, 0.6, 1.0, 1.67] {
            let content = lone_letter_content(gap, Font::Helvetica, show);
            assert_eq!(tokens_of(&content, Font::Helvetica), want, "gap {gap} em, {show}");
            let spans = PdfDocument::from_bytes(pdf(&content, Font::Helvetica))
                .expect("open")
                .extract_spans(0)
                .expect("extract_spans");
            let letters: Vec<f32> = spans
                .iter()
                .filter(|span| span.text.trim() == "a")
                .map(|span| span.bbox.width)
                .collect();
            assert_eq!(letters.len(), 3, "gap {gap} em, {show}: {letters:?}");
            assert!(
                letters.iter().all(|width| (width - letter).abs() < 0.05),
                "gap {gap} em, {show}: {letters:?}"
            );
        }
    }
}

/// One page that shows each line of `lines` word by word, every piece of a word its own `Tm` + `Tj` in one
/// text object. `gap(line, piece)` is the gap in em after a piece (the index counts the pieces of the
/// line); between two words the face's 0.278 em space comes on top of it.
fn pieces_content(size: f32, lines: &[Vec<Vec<String>>], gap: impl Fn(usize, usize) -> f32, font: Font) -> Vec<u8> {
    let mut ops = vec!["BT".to_string(), format!("/F1 {size} Tf")];
    for (k, line) in lines.iter().enumerate() {
        let y = 740.0 - k as f32 * 30.0;
        let mut x = 72.0f32;
        let mut i = 0;
        for (w, word) in line.iter().enumerate() {
            for piece in word {
                ops.push(format!("1 0 0 1 {x:.4} {y:.3} Tm ({piece}) Tj"));
                x += font.advance(piece, size) + gap(k, i) * size;
                i += 1;
            }
            if w + 1 < line.len() {
                x += 0.278 * size;
            }
        }
    }
    ops.push("ET".to_string());
    ops.join("\n").into_bytes()
}

/// The words of `VOCABULARY` two to a line, each cut into pieces by `cut`.
fn pairs(cut: impl Fn(usize, &str) -> Vec<String>) -> Vec<Vec<Vec<String>>> {
    VOCABULARY
        .chunks(2)
        .take(3)
        .map(|pair| pair.iter().enumerate().map(|(n, word)| cut(n, word)).collect())
        .collect()
}

fn letters(word: &str) -> Vec<String> {
    word.chars().map(String::from).collect()
}

fn drawn(lines: &[Vec<Vec<String>>]) -> Vec<String> {
    lines.iter().flatten().map(|word| word.concat()).collect()
}

/// A deterministic offset in [-1, 1] for the gap after a piece.
fn jitter(seed: u64) -> f32 {
    let v = (seed * 2_654_435_761) % 4_294_967_296;
    (v as f64 / 4_294_967_296.0 * 2.0 - 1.0) as f32
}

/// A word placed glyph by glyph that shows one pair of letters in one string stays whole: most of its
/// letter boundaries are jumps, so their mean gap is the placement gap.
#[test]
fn a_word_placed_glyph_by_glyph_with_one_pair_in_a_show_stays_whole() {
    let lines: Vec<Vec<Vec<String>>> = VOCABULARY
        .iter()
        .take(6)
        .map(|word| {
            let w = word.as_bytes();
            let s = |a: usize, b: usize| String::from_utf8(w[a..b].to_vec()).expect("ascii");
            vec![vec![s(0, 1), s(1, 2), s(2, 4), s(4, 5), s(5, w.len())]]
        })
        .collect();
    for (name, font) in [("Helvetica", Font::Helvetica), EMBEDDED_FACES[2]] {
        for tracking in [0.25f32, 0.30, 0.40] {
            let content = pieces_content(10.0, &lines, |_, _| tracking, font);
            assert_eq!(
                tokens_of(&content, font),
                drawn(&lines),
                "{name}, tracking {tracking} em"
            );
        }
    }
}

/// Two words placed glyph by glyph with a pair of letters in one string each come apart, and whole.
#[test]
fn two_glyph_placed_words_with_a_pair_in_a_show_each_come_apart_whole() {
    let lines = pairs(|n, word| {
        let mut pieces = letters(word);
        let at = if n == 0 { 1 } else { 3 };
        let pair = pieces.remove(at + 1);
        pieces[at].push_str(&pair);
        pieces
    });
    for (name, font) in [("Helvetica", Font::Helvetica), EMBEDDED_FACES[2]] {
        let content = pieces_content(10.0, &lines, |_, _| 0.30, font);
        assert_eq!(tokens_of(&content, font), drawn(&lines), "{name}");
    }
}

/// A word in pieces of two letters, then a word: the seams inside the word are no placement gap, so the
/// word gap after it still parts the two words.
#[test]
fn a_word_in_pieces_and_then_a_word_part_at_the_word_gap() {
    let lines = pairs(|n, word| {
        if n == 0 {
            word.as_bytes()
                .chunks(2)
                .map(|c| String::from_utf8(c.to_vec()).expect("ascii"))
                .collect()
        } else {
            vec![word.to_string()]
        }
    });
    for (seam, gap) in [(0.15f32, 0.30f32), (0.22, 0.30), (0.22, 0.40)] {
        // The gap after the last piece comes on top of the 0.278 em space. ~keep
        let content = pieces_content(
            10.0,
            &lines,
            |_, i| if i == 2 { gap - 0.278 } else { seam },
            Font::Helvetica,
        );
        assert_eq!(
            tokens_of(&content, Font::Helvetica),
            drawn(&lines),
            "seam {seam} em, gap {gap} em"
        );
    }
}

/// Letters set in clusters of two, each cluster its own `Tm` at an even gap with no tracking inside, are
/// the same bytes as short words placed one by one, and come out apart as such.
#[test]
fn clusters_of_two_letters_at_an_even_gap_come_out_apart() {
    let lines: Vec<Vec<Vec<String>>> = VOCABULARY
        .iter()
        .take(6)
        .map(|word| {
            word.as_bytes()
                .chunks(2)
                .map(|c| vec![String::from_utf8(c.to_vec()).expect("ascii")])
                .collect()
        })
        .collect();
    for gap in [0.25f32, 0.30, 0.40] {
        let content = pieces_content(10.0, &lines, |_, _| gap - 0.278, Font::Helvetica);
        assert_eq!(tokens_of(&content, Font::Helvetica), drawn(&lines), "gap {gap} em");
    }
}

/// Words placed glyph by glyph at a negative tracking: from 0.8 word spaces the word gap parts the
/// words (-0.05 em leaves 0.82 of Helvetica's space); under it they stay in one run (-0.06 em leaves 0.78).
#[test]
fn tracked_words_part_only_at_a_word_gap_of_at_least_0_8_word_spaces() {
    let lines = pairs(|_, word| letters(word));
    let apart = pieces_content(10.0, &lines, |_, _| -0.05, Font::Helvetica);
    assert_eq!(tokens_of(&apart, Font::Helvetica), drawn(&lines), "tracking -0.05 em");
    let joined: Vec<String> = lines
        .iter()
        .map(|line| drawn(std::slice::from_ref(line)).concat())
        .collect();
    let together = pieces_content(10.0, &lines, |_, _| -0.06, Font::Helvetica);
    assert_eq!(tokens_of(&together, Font::Helvetica), joined, "tracking -0.06 em");
}

/// Words a page places one by one at Helvetica 10 pt keep one run at a gap of 0.234 em (0.84 of the word space)
/// and part at 0.238 em (0.86 of it): the bound is 0.85 of the word space.
#[test]
fn words_one_per_show_part_at_0_86_word_spaces_and_not_at_0_84() {
    let joined: Vec<String> = (0..3).map(|_| VOCABULARY.concat()).collect();
    assert_eq!(
        tokens_at(
            10.0,
            Pieces::Words,
            0.234,
            Layout::OneTextObject,
            Font::Helvetica,
            100.0
        ),
        joined,
        "gap 0.234 em"
    );
    assert_eq!(
        tokens_at(
            10.0,
            Pieces::Words,
            0.238,
            Layout::OneTextObject,
            Font::Helvetica,
            100.0
        ),
        expected(),
        "gap 0.238 em"
    );
}

/// Letters placed one by one at a tracking that leaves a word gap of 0.81 of the word space part the words, and
/// at 0.79 of it keep them in one run: the least gap is 0.8 of the word space, whatever the placement gap.
#[test]
fn tracked_words_part_at_0_81_word_spaces_and_not_at_0_79() {
    let lines = pairs(|_, word| letters(word));
    let tracking = |share: f32| share * 0.278 - 0.278;
    let apart = pieces_content(10.0, &lines, |_, _| tracking(0.81), Font::Helvetica);
    assert_eq!(
        tokens_of(&apart, Font::Helvetica),
        drawn(&lines),
        "word gap 0.81 word spaces"
    );
    let joined: Vec<String> = lines
        .iter()
        .map(|line| drawn(std::slice::from_ref(line)).concat())
        .collect();
    let together = pieces_content(10.0, &lines, |_, _| tracking(0.79), Font::Helvetica);
    assert_eq!(
        tokens_of(&together, Font::Helvetica),
        joined,
        "word gap 0.79 word spaces"
    );
}

/// Letters drawn over each other at a tight tracking, with or without jitter, keep one run per line: a
/// word gap near zero or below is no word gap, whatever the run's placement gap. The first letter of a
/// line keeps the pen right of its own origin: a matrix that sets the pen before the run began is a
/// move back, and a move back starts a new run.
#[test]
fn a_word_gap_near_zero_keeps_glyph_placed_words_in_one_run() {
    let lines = pairs(|_, word| letters(word));
    for (tracking, spread) in [(0.30f32, 0.0f32), (0.30, 0.10), (0.20, 0.20)] {
        let gap = |k: usize, i: usize| {
            let jittered = -tracking + spread * jitter((k * 31 + i * 7 + 3) as u64);
            match i {
                0 => jittered.max(-0.9 * Font::Helvetica.advance(&lines[k][0][0], 1.0)),
                _ => jittered,
            }
        };
        let content = pieces_content(10.0, &lines, gap, Font::Helvetica);
        let spans = PdfDocument::from_bytes(pdf(&content, Font::Helvetica))
            .expect("open")
            .extract_spans(0)
            .expect("spans");
        assert_eq!(
            spans.len(),
            lines.len(),
            "tracking -{tracking} em, jitter {spread}: {:?}",
            spans.iter().map(|s| &s.text).collect::<Vec<_>>()
        );
    }
}

/// A Type3 face measures its word space in 1/1000 em whatever its font matrix: words 0.30 and 0.45 em
/// apart part, and a word in pieces with a seam of 0.15 or 0.22 em stays whole.
#[test]
fn a_type3_face_parts_words_at_a_word_space_whatever_its_font_matrix() {
    for matrix in [0.001f32, 0.01, 0.002, 0.0005, 0.00025] {
        let font = Font::Type3 { matrix, space: 278 };
        for gap in [0.30f32, 0.45] {
            assert_eq!(
                tokens_at(10.0, Pieces::Words, gap, Layout::OneTextObject, font, 100.0),
                expected(),
                "font matrix {matrix}, gap {gap} em"
            );
        }
        for seam in [0.15f32, 0.22] {
            assert_eq!(
                tokens_at(9.0, Pieces::SplitWords, seam, Layout::OneTextObject, font, 100.0),
                expected(),
                "font matrix {matrix}, seam {seam} em"
            );
        }
    }
}

/// The page content of `content_at` with every unit text matrix replaced by `matrix`.
fn under_matrix(content: Vec<u8>, matrix: &str) -> String {
    String::from_utf8(content).expect("ascii").replace("1 0 0 1 ", matrix)
}

/// A run under a vertically flipped matrix (`d < 0`) or a sheared one (`c != 0`) takes the same rule:
/// words part. Under the flip, a word in pieces stays whole too.
#[test]
fn flipped_and_sheared_runs_part_words_and_keep_pieces_whole() {
    for (name, matrix, gaps, seams) in [
        ("flipped", "1 0 0 -1 ", [0.30f32, 0.45], &[0.15f32, 0.22][..]),
        ("sheared", "1 0 0.3 1 ", [0.45, 0.60], &[][..]),
    ] {
        let turn = |content: Vec<u8>| under_matrix(content, matrix);
        for gap in gaps {
            let content = turn(content_at(
                10.0,
                Pieces::Words,
                gap,
                Layout::OneTextObject,
                Font::Helvetica,
                100.0,
            ));
            assert_eq!(
                tokens_of(content.as_bytes(), Font::Helvetica),
                expected(),
                "{name}, gap {gap} em"
            );
        }
        for &seam in seams {
            let content = turn(content_at(
                9.0,
                Pieces::SplitWords,
                seam,
                Layout::OneTextObject,
                Font::Helvetica,
                100.0,
            ));
            assert_eq!(
                tokens_of(content.as_bytes(), Font::Helvetica),
                expected(),
                "{name}, seam {seam} em"
            );
        }
    }
}

/// Known defect: a sheared run's width reads the shear term `c`, so its words in pieces at a 0.15 em
/// seam run together into one token per line. The run width reads the matrix column (a, c), not (a, b), until the
/// source of a wrong off-diagonal term in the captured matrix is fixed; this test then goes red. ~keep
#[test]
fn known_defect_sheared_words_in_pieces_run_together() {
    let glued: Vec<String> = expected().chunks(VOCABULARY.len()).map(|line| line.concat()).collect();
    let content = under_matrix(
        content_at(
            9.0,
            Pieces::SplitWords,
            0.15,
            Layout::OneTextObject,
            Font::Helvetica,
            100.0,
        ),
        "1 0 0.3 1 ",
    );
    assert_eq!(tokens_of(content.as_bytes(), Font::Helvetica), glued);
}

/// A `Tf` that names a font the page does not define leaves the run without a cached font, and the run
/// keeps its old path: one span per line.
#[test]
fn a_run_in_a_font_the_page_does_not_define_keeps_its_old_path() {
    let content = String::from_utf8(content(
        Pieces::Words,
        0.6,
        Layout::OneTextObject,
        Font::Helvetica,
        100.0,
    ))
    .expect("ascii")
    .replace("/F1 ", "/F9 ");
    let spans = PdfDocument::from_bytes(pdf(content.as_bytes(), Font::Helvetica))
        .expect("open")
        .extract_spans(0)
        .expect("spans");
    assert_eq!(
        spans.len(),
        3,
        "{:?}",
        spans.iter().map(|s| &s.text).collect::<Vec<_>>()
    );
}

/// The scripts that write no space between words. Most take 26 places in a row; Lao and Tibetan skip the places
/// no letter holds, the kana extension repeats its 16 letters, and the CJK marks take the marks of the Han and kana
/// scripts.
fn script_face(script: &str) -> Font {
    let codes = match script {
        "khmer" => std::array::from_fn(|i| 0x1780 + i as u32),
        "thai" => std::array::from_fn(|i| 0x0E01 + i as u32),
        "burmese" => std::array::from_fn(|i| 0x1000 + i as u32),
        "han" => std::array::from_fn(|i| 0x4E00 + i as u32),
        "kana" => std::array::from_fn(|i| 0x3042 + i as u32),
        "halfwidth-katakana" => std::array::from_fn(|i| 0xFF71 + i as u32),
        "kana-extension" => std::array::from_fn(|i| 0x31F0 + (i % 16) as u32),
        "han-extension-g" => std::array::from_fn(|i| 0x30000 + i as u32),
        "han-extension-h" => std::array::from_fn(|i| 0x31350 + i as u32),
        "han-extension-j" => std::array::from_fn(|i| 0x323B0 + i as u32),
        "compatibility-ideographs" => std::array::from_fn(|i| 0xF900 + i as u32),
        "bopomofo" => std::array::from_fn(|i| 0x3105 + i as u32),
        "yi" => std::array::from_fn(|i| 0xA000 + i as u32),
        "tangut" => std::array::from_fn(|i| 0x17000 + i as u32),
        "javanese" => std::array::from_fn(|i| 0xA984 + i as u32),
        // The consonants U+0F40..U+0F47 and U+0F49..U+0F5A: no letter holds U+0F48. ~keep
        "tibetan" => std::array::from_fn(|i| 0x0F40 + i as u32 + u32::from(i >= 8)),
        // The ideographic marks of the CJK symbols block, each of the Han or a kana script by its script
        // extensions. ~keep
        "cjk-marks" => [
            0x3001, 0x3002, 0x3003, 0x3005, 0x3006, 0x3007, 0x3008, 0x3009, 0x300A, 0x300B, 0x300C, 0x300D, 0x300E,
            0x300F, 0x3010, 0x3011, 0x3021, 0x3022, 0x3023, 0x3024, 0x3025, 0x3026, 0x3027, 0x3028, 0x3029, 0x3038,
        ],
        "lao" => [
            0x0E81, 0x0E82, 0x0E84, 0x0E87, 0x0E88, 0x0E8A, 0x0E8D, 0x0E94, 0x0E95, 0x0E96, 0x0E97, 0x0E99, 0x0E9A,
            0x0E9B, 0x0E9C, 0x0E9D, 0x0E9E, 0x0E9F, 0x0EA1, 0x0EA2, 0x0EA3, 0x0EA5, 0x0EA7, 0x0EAA, 0x0EAB, 0x0EAD,
        ],
        other => panic!("no such script row: {other}"),
    };
    Font::Script { codes }
}

/// The text the face shows for the codes of `text`: lowercase letters take the letters of the script.
fn shown(font: Font, text: &str) -> String {
    let Font::Script { codes } = font else {
        return text.to_string();
    };
    text.chars()
        .map(|c| match c {
            'a'..='z' => char::from_u32(codes[(c as u8 - b'a') as usize]).expect("a scalar value"),
            _ => c,
        })
        .collect()
}

/// Six words of six letters, each its own line, each shown in clusters of `group` letters.
fn cluster_lines(group: usize) -> Vec<Vec<Vec<String>>> {
    VOCABULARY
        .iter()
        .take(6)
        .map(|word| {
            let clusters = word
                .as_bytes()
                .chunks(group)
                .map(|c| String::from_utf8(c.to_vec()).expect("ascii"))
                .collect();
            vec![clusters]
        })
        .collect()
}

/// A word of a script with no word spaces, set in clusters of one or two letters, each cluster its own `Tm` at an
/// even gap of 0.25, 0.40 or 0.60 em, stays one word: no gap between two clusters is a word break.
fn assert_clusters_stay_whole(script: &str) {
    let font = script_face(script);
    for group in [1usize, 2] {
        let lines = cluster_lines(group);
        let whole: Vec<String> = lines.iter().map(|line| shown(font, &line[0].concat())).collect();
        for gap in [0.25f32, 0.40, 0.60] {
            let content = pieces_content(10.0, &lines, |_, _| gap, font);
            assert_eq!(
                tokens_of(&content, font),
                whole,
                "{script}, {group} letters per show, gap {gap} em"
            );
        }
    }
}

/// Two words of a script with no word spaces, each its own `Tm`, stay one token at a gap of 0.30, 0.45 and 1.0 em:
/// the script has no word space for the gap to stand for.
fn assert_words_one_per_show_stay_glued(script: &str) {
    let font = script_face(script);
    let lines: Vec<Vec<Vec<String>>> = VOCABULARY
        .chunks(2)
        .take(3)
        .map(|pair| pair.iter().map(|word| vec![word.to_string()]).collect())
        .collect();
    let glued: Vec<String> = lines
        .iter()
        .map(|line| shown(font, &line.iter().map(|word| word.concat()).collect::<String>()))
        .collect();
    for gap in [0.30f32, 0.45, 1.0] {
        // The 0.278 em that `pieces_content` puts between two words comes on top of the gap after a piece. ~keep
        let content = pieces_content(10.0, &lines, |_, _| gap - 0.278, font);
        assert_eq!(tokens_of(&content, font), glued, "{script}, gap {gap} em");
    }
}

macro_rules! spaceless_script_rows {
    ($script:literal: $clusters:ident, $glued:ident) => {
        #[test]
        fn $clusters() {
            assert_clusters_stay_whole($script);
        }

        #[test]
        fn $glued() {
            assert_words_one_per_show_stay_glued($script);
        }
    };
}

spaceless_script_rows!("khmer": khmer_clusters_stay_whole_at_every_gap, khmer_words_one_per_show_stay_glued);
spaceless_script_rows!("thai": thai_clusters_stay_whole_at_every_gap, thai_words_one_per_show_stay_glued);
spaceless_script_rows!("lao": lao_clusters_stay_whole_at_every_gap, lao_words_one_per_show_stay_glued);
spaceless_script_rows!("burmese": burmese_clusters_stay_whole_at_every_gap, burmese_words_one_per_show_stay_glued);
spaceless_script_rows!("han": han_clusters_stay_whole_at_every_gap, han_words_one_per_show_stay_glued);
spaceless_script_rows!("kana": kana_clusters_stay_whole_at_every_gap, kana_words_one_per_show_stay_glued);
spaceless_script_rows!("halfwidth-katakana": halfwidth_katakana_clusters_stay_whole_at_every_gap, halfwidth_katakana_words_one_per_show_stay_glued);
spaceless_script_rows!("kana-extension": kana_extension_clusters_stay_whole_at_every_gap, kana_extension_words_one_per_show_stay_glued);
spaceless_script_rows!("han-extension-g": han_extension_g_clusters_stay_whole_at_every_gap, han_extension_g_words_one_per_show_stay_glued);
spaceless_script_rows!("han-extension-h": han_extension_h_clusters_stay_whole_at_every_gap, han_extension_h_words_one_per_show_stay_glued);
spaceless_script_rows!("han-extension-j": han_extension_j_clusters_stay_whole_at_every_gap, han_extension_j_words_one_per_show_stay_glued);
spaceless_script_rows!("compatibility-ideographs": compatibility_ideograph_clusters_stay_whole_at_every_gap, compatibility_ideograph_words_one_per_show_stay_glued);
spaceless_script_rows!("cjk-marks": cjk_mark_clusters_stay_whole_at_every_gap, cjk_mark_words_one_per_show_stay_glued);
spaceless_script_rows!("bopomofo": bopomofo_clusters_stay_whole_at_every_gap, bopomofo_words_one_per_show_stay_glued);
spaceless_script_rows!("tibetan": tibetan_clusters_stay_whole_at_every_gap, tibetan_words_one_per_show_stay_glued);
spaceless_script_rows!("yi": yi_clusters_stay_whole_at_every_gap, yi_words_one_per_show_stay_glued);
spaceless_script_rows!("tangut": tangut_clusters_stay_whole_at_every_gap, tangut_words_one_per_show_stay_glued);
spaceless_script_rows!("javanese": javanese_clusters_stay_whole_at_every_gap, javanese_words_one_per_show_stay_glued);

/// A Latin word followed by a word of a script with no word spaces still parts at the word gap: the word before
/// the gap is Latin, which writes a space.
#[test]
fn a_latin_word_before_a_script_word_parts_at_the_word_gap() {
    let pairs = [("PEOPLE", "market"), ("MARKET", "number"), ("NUMBER", "system")];
    for script in ["khmer", "thai", "lao", "burmese", "han", "kana"] {
        let font = script_face(script);
        let want: Vec<String> = pairs
            .iter()
            .flat_map(|(latin, word)| [latin.to_string(), shown(font, word)])
            .collect();
        for gap in [0.30f32, 0.45] {
            let mut ops = vec!["BT".to_string(), "/F1 10 Tf".to_string()];
            for (k, (latin, word)) in pairs.iter().enumerate() {
                let y = 740.0 - k as f32 * 30.0;
                let x = 72.0 + font.advance(latin, 10.0) + gap * 10.0;
                ops.push(format!("1 0 0 1 72 {y:.3} Tm ({latin}) Tj"));
                ops.push(format!("1 0 0 1 {x:.3} {y:.3} Tm ({word}) Tj"));
            }
            ops.push("ET".to_string());
            assert_eq!(
                tokens_of(ops.join("\n").as_bytes(), font),
                want,
                "Latin then {script}, gap {gap} em"
            );
        }
    }
}
/// The limit of the rule under a condensed scaling. Under `Tz 50` two words 1.2 scaled word spaces apart
/// stay in one run, as before the `Tm` word-gap rule: the run ends, and the unscaled word space of the span
/// merge joins the two again. Words two scaled word spaces apart part.
#[test]
fn condensed_words_stay_whole_at_1_2_scaled_word_spaces_and_part_at_two() {
    let count = |spaces: f32| {
        let mut ops = vec!["BT".to_string(), format!("/F1 {SIZE} Tf 50 Tz")];
        for (line, pair) in VOCABULARY.chunks(2).take(3).enumerate() {
            let y = 720.0 - line as f32 * 24.0;
            let second = 72.0 + 0.5 * (Font::Helvetica.advance(pair[0], SIZE) + spaces * 0.278 * SIZE);
            ops.push(format!("1 0 0 1 72.000 {y:.3} Tm ({}) Tj", pair[0]));
            ops.push(format!("1 0 0 1 {second:.3} {y:.3} Tm ({}) Tj", pair[1]));
        }
        ops.push("ET".to_string());
        tokens_of(ops.join("\n").as_bytes(), Font::Helvetica).len()
    };
    let sweep: Vec<(u32, usize)> = (8..=22).map(|k| (k * 10, count(k as f32 / 10.0))).collect();
    assert_eq!(count(1.2), 3, "1.2 scaled word spaces: {sweep:?}");
    assert_eq!(count(2.0), 6, "two scaled word spaces: {sweep:?}");
}

/// The word space is measured at the font size of the text state. Under a text matrix that doubles the
/// glyphs, words 0.30 and 0.45 em apart part as they do under the unit matrix.
#[test]
fn words_under_a_doubling_text_matrix_part_at_a_word_space_of_the_font_size() {
    for gap in [0.30f32, 0.45] {
        let mut ops = vec!["BT".to_string(), "/F1 5 Tf".to_string()];
        for line in 0..3 {
            let y = 720.0 - line as f32 * 24.0;
            let mut x = 72.0f32;
            for word in VOCABULARY {
                ops.push(format!("2 0 0 2 {x:.3} {y:.3} Tm ({word}) Tj"));
                x += 2.0 * (Font::Helvetica.advance(word, 5.0) + gap * 5.0);
            }
        }
        ops.push("ET".to_string());
        assert_eq!(
            tokens_of(ops.join("\n").as_bytes(), Font::Helvetica),
            expected(),
            "gap {gap} em"
        );
    }
}

/// Words of a Type3 face placed with `Td`, a fifth of an em apart, part under a font matrix of 0.01 and of 1,
/// as before the `Tm` word-gap rule: the rule reads the font matrix for its own word space only.
#[test]
fn type3_words_placed_with_td_part_at_a_fifth_of_an_em() {
    for matrix in [0.01f32, 1.0] {
        let font = Font::Type3 { matrix, space: 278 };
        let mut ops = vec!["BT".to_string(), "/F1 10 Tf".to_string()];
        for line in 0..3 {
            let y = 720.0 - line as f32 * 24.0;
            ops.push(format!("1 0 0 1 72 {y:.3} Tm"));
            let mut step = 0.0f32;
            for word in VOCABULARY {
                ops.push(format!("{step:.3} 0 Td ({word}) Tj"));
                step = font.advance(word, 10.0) + 0.20 * 10.0;
            }
        }
        ops.push("ET".to_string());
        assert_eq!(
            tokens_of(ops.join("\n").as_bytes(), font),
            expected(),
            "font matrix {matrix}"
        );
    }
}

/// A Han face whose codes `x`, `y` and `z` show a digit, a fullwidth exclamation mark and a zero width space.
fn han_face_with_other_marks() -> Font {
    let mut codes: [u32; 26] = std::array::from_fn(|i| 0x4E00 + i as u32);
    codes[23] = 0x33;
    codes[24] = 0xFF01;
    codes[25] = 0x200B;
    Font::Script { codes }
}

/// Three lines of two pieces, each piece its own `Tm`, `gap` em apart.
fn two_piece_lines(first_tail: &str, first_head: &str) -> Vec<Vec<Vec<String>>> {
    [("ab", "cde"), ("fg", "hij"), ("kl", "mno")]
        .iter()
        .map(|(first, second)| {
            vec![
                vec![format!("{first_head}{first}{first_tail}")],
                vec![second.to_string()],
            ]
        })
        .collect()
}

/// A run of a script with no word spaces that ends in `tail` stays one run with the word after it at a gap of
/// 0.30 and 0.90 em, as before the `Tm` word-gap rule.
fn assert_a_spaceless_run_with_this_tail_takes_the_next_word(tail: &str, whole_tokens: bool) {
    let font = han_face_with_other_marks();
    let lines = two_piece_lines(tail, "");
    for gap in [0.30f32, 0.90] {
        let content = pieces_content(10.0, &lines, |_, _| gap - 0.278, font);
        let spans = PdfDocument::from_bytes(pdf(&content, font))
            .expect("open")
            .extract_spans(0)
            .expect("spans");
        let texts: Vec<&String> = spans.iter().map(|s| &s.text).collect();
        assert_eq!(spans.len(), lines.len(), "tail {tail:?}, gap {gap} em: {texts:?}");
        if whole_tokens {
            let want: Vec<String> = lines
                .iter()
                .map(|line| shown(font, &line.iter().map(|word| word.concat()).collect::<String>()))
                .collect();
            assert_eq!(tokens_of(&content, font), want, "tail {tail:?}, gap {gap} em");
        }
    }
}

#[test]
fn a_spaceless_script_run_that_ends_in_a_digit_takes_the_next_word() {
    assert_a_spaceless_run_with_this_tail_takes_the_next_word("x", true);
}

#[test]
fn a_spaceless_script_run_that_ends_in_a_latin_letter_takes_the_next_word() {
    assert_a_spaceless_run_with_this_tail_takes_the_next_word("A", true);
}

#[test]
fn a_spaceless_script_run_that_ends_in_a_fullwidth_mark_takes_the_next_word() {
    assert_a_spaceless_run_with_this_tail_takes_the_next_word("y", true);
}

#[test]
fn a_spaceless_script_run_that_ends_in_a_zero_width_space_takes_the_next_word() {
    assert_a_spaceless_run_with_this_tail_takes_the_next_word("z", false);
}

/// A run that starts with Latin letters and ends in a script with no word spaces takes the next word too: a
/// letter of such a script anywhere in the run decides, not only the first letter.
#[test]
fn a_run_that_starts_latin_and_ends_in_a_spaceless_script_takes_the_next_word() {
    let font = han_face_with_other_marks();
    let lines = two_piece_lines("", "PEOPLE");
    for gap in [0.30f32, 0.90] {
        let content = pieces_content(10.0, &lines, |_, _| gap - 0.278, font);
        let spans = PdfDocument::from_bytes(pdf(&content, font))
            .expect("open")
            .extract_spans(0)
            .expect("spans");
        let texts: Vec<&String> = spans.iter().map(|s| &s.text).collect();
        assert_eq!(spans.len(), lines.len(), "gap {gap} em: {texts:?}");
    }
}

/// A letter of a script with no word spaces in the middle of a run decides too. Each line shows two Latin letters,
/// a Thai letter and a Latin letter, each piece its own `Tm` at the pen, then a Latin word 0.90 em on: the run
/// takes the word, although it held no Thai letter when the first `Tm` continued it.
#[test]
fn a_run_with_a_spaceless_letter_in_the_middle_takes_the_next_word() {
    let font = script_face("thai");
    let lines: Vec<Vec<Vec<String>>> = [("AB", "c", "D", "EF"), ("GH", "i", "J", "KL"), ("MN", "o", "P", "QR")]
        .iter()
        .map(|(head, middle, tail, next)| {
            vec![
                vec![head.to_string(), middle.to_string(), tail.to_string()],
                vec![next.to_string()],
            ]
        })
        .collect();
    // The 0.278 em that `pieces_content` puts between two words comes on top of the 0.62 em. ~keep
    let content = pieces_content(10.0, &lines, |_, piece| if piece == 2 { 0.62 } else { 0.0 }, font);
    let want: Vec<String> = lines.iter().map(|line| shown(font, &line.concat().concat())).collect();
    assert_eq!(tokens_of(&content, font), want);
}

/// A Type3 face measures the `Tm` word gap against its own space, as other faces do. Under a font matrix of
/// 0.01 and a space of half an em, words 0.30 em apart stay in one run per line, as in an embedded face with
/// the same space, and words 0.60 em apart part in both.
#[test]
fn a_type3_face_with_a_wide_space_measures_the_word_gap_against_it() {
    let type3 = Font::Type3 {
        matrix: 0.01,
        space: 500,
    };
    let embedded = Font::Embedded { space: 500 };
    for (gap, tokens_per_line) in [(0.30f32, 1), (0.60, VOCABULARY.len())] {
        let got = tokens_at(10.0, Pieces::Words, gap, Layout::OneTextObject, type3, 100.0);
        let like = tokens_at(10.0, Pieces::Words, gap, Layout::OneTextObject, embedded, 100.0);
        assert_eq!(got, like, "gap {gap} em: the Type3 face against the embedded face");
        assert_eq!(got.len(), 3 * tokens_per_line, "gap {gap} em: {got:?}");
    }
}

/// A run under a vertically flipped matrix or a sheared one takes the same rule for a run of one
/// letter: a word placed letter by letter stays whole at a wide tracking, and so does a two-letter word.
#[test]
fn flipped_and_sheared_words_placed_letter_by_letter_stay_whole() {
    let long: Vec<Vec<Vec<String>>> = VOCABULARY.iter().take(3).map(|word| vec![letters(word)]).collect();
    let short = ["of", "to", "in"];
    let short_lines: Vec<Vec<Vec<String>>> = short.iter().map(|word| vec![letters(word)]).collect();
    for (name, matrix) in [("flipped", "1 0 0 -1 "), ("sheared", "1 0 0.3 1 ")] {
        for tracking in [1.15f32, 1.50] {
            let content = under_matrix(pieces_content(10.0, &long, |_, _| tracking, Font::Helvetica), matrix);
            assert_eq!(
                tokens_of(content.as_bytes(), Font::Helvetica),
                drawn(&long),
                "{name}, tracking {tracking} em"
            );
        }
        let content = under_matrix(pieces_content(10.0, &short_lines, |_, _| 0.50, Font::Helvetica), matrix);
        assert_eq!(
            tokens_of(content.as_bytes(), Font::Helvetica),
            short,
            "{name}, two letters, tracking 0.5 em"
        );
    }
}
