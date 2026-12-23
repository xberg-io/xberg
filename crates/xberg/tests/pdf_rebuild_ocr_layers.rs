//! The page rebuild for out-of-order short strings. A page whose strings are pieces of words takes it,
//! drawn or in a text layer, and each seam is judged by its gap (#962). A page whose strings are words
//! takes it only when the text is an invisible OCR layer (#4803): there the rebuild writes a space
//! between any two strings, except in scripts without spaces, beside CJK characters, before a
//! combining mark and at punctuation.
//!
//! Each test builds its own page and compares the text with the lines it drew.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use std::collections::HashMap;
use std::fmt::Write as _;
use xberg::{ExtractionConfig, OcrMode};

const LABELS: &str = "NORTH METER SOUTH POLE WATER TRENCH STORM HYDRANT DRAIN WALL ROAD BOX FENCE INLET VALVE BASIN \
                      SEWER POWER MAIN GRADE RAMP CURB PIPE LINE GATE TANK PUMP SLOPE";

const MANUAL: [&str; 10] = [
    "Switch the boiler off with the main key",
    "Remove the front cover of the housing",
    "Put the probe in the measuring point",
    "Wait until the display shows the letter",
    "Read the value and write it down",
    "Close the point with the plastic cap",
    "Set the boiler to the lowest load",
    "Compare the value with the table",
    "Turn the screw when it is too high",
    "Repeat the check after ten minutes",
];

const TINY: &str = "The picture part with this relation was not found in the file";

const DRIFT: [f32; 7] = [0.0, 1.2, -0.8, 1.9, 0.4, -0.3, 1.5];

/// A baseline step between every two neighbours. Strings that are nearly level and touch are joined, and can be
/// read out of order, before the rebuild sees them.
const STEP: [f32; 2] = [0.0, 1.8];

/// Helvetica advance width of a letter; 556 for a digit.
fn advance(c: char) -> f32 {
    const LOWER: [u16; 26] = [
        556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500,
        722, 500, 500, 500,
    ];
    const UPPER: [u16; 26] = [
        667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667,
        944, 667, 667, 611,
    ];
    match c {
        'a'..='z' => f32::from(LOWER[c as usize - 'a' as usize]),
        'A'..='Z' => f32::from(UPPER[c as usize - 'A' as usize]),
        '-' => 333.0,
        '/' => 278.0,
        '"' => 355.0,
        '\'' => 191.0,
        _ => 556.0,
    }
}

fn width(text: &str, size: f32) -> f32 {
    text.chars().map(advance).sum::<f32>() * size / 1000.0
}

fn escaped(text: &str) -> String {
    text.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)")
}

#[derive(Default)]
struct Page {
    ops: Vec<String>,
    lines: Vec<String>,
    marks: Vec<String>,
    /// The code point that `F2` shows for `A`; `B` to `Z` follow it.
    base: u32,
    /// The page draws its content through a Form XObject.
    in_form: bool,
}

impl Page {
    fn put(&mut self, x: f32, y: f32, text: &str, size: f32) {
        self.ops.push(format!(
            "BT /F1 {size} Tf 1 0 0 1 {x:.2} {y:.2} Tm ({}) Tj ET",
            escaped(text)
        ));
    }

    fn line(&mut self, x: f32, y: f32, text: &str, size: f32) {
        self.lines.push(text.to_owned());
        self.put(x, y, text, size);
    }

    /// Four pairs of short marks; in each pair the right one is drawn first and stands 2 pt higher,
    /// which opens the rebuild gate.
    fn add_marks(&mut self) {
        for m in 0..4 {
            let (a, b) = (format!("{}A", m + 1), format!("{}B", m + 1));
            self.put(300.0, 122.0 - m as f32 * 30.0, &a, 8.0);
            self.put(100.0, 120.0 - m as f32 * 30.0, &b, 8.0);
            self.marks.extend([a, b]);
        }
    }

    /// One invisible string, scaled to the box that the engine measured for it.
    fn hidden(&mut self, font: &str, x: f32, y: f32, text: &str, box_width: f32) {
        let scale = 100.0 * box_width / width(text, 9.0);
        self.ops.push(format!(
            "BT 3 Tr /{font} 9 Tf {scale:.1} Tz 1 0 0 1 {x:.2} {y:.2} Tm ({}) Tj ET",
            escaped(text)
        ));
    }

    fn pdf(&self) -> Vec<u8> {
        let body = self.ops.join("\n");
        let cmap = format!(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /X def 1 begincodespacerange <00> \
             <FF> endcodespacerange 1 beginbfrange <41> <5A> <{:04X}> endbfrange endcmap end end",
            self.base
        );
        let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding";
        let page_body = if self.in_form { "/Fm0 Do" } else { &body };
        let fonts = "<< /Font << /F1 5 0 R /F2 6 0 R >> >>";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R \
             /F2 6 0 R >> /XObject << /Fm0 8 0 R >> >> >>"
                .to_owned(),
            format!("<< /Length {} >>\nstream\n{page_body}\nendstream", page_body.len()),
            format!("{font} >>"),
            format!("{font} /ToUnicode 7 0 R >>"),
            format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()),
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 612 792] /Resources {fonts} /Length {} >>\n\
                 stream\n{body}\nendstream",
                body.len()
            ),
        ];
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            let _ = write!(pdf, "{} 0 obj\n{object}\nendobj\n", index + 1);
        }
        let xref = pdf.len();
        pdf.push_str("xref\n0 9\n0000000000 65535 f \n");
        for offset in offsets {
            let _ = writeln!(pdf, "{offset:010} 00000 n ");
        }
        let _ = write!(pdf, "trailer << /Size 9 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n");
        pdf.into_bytes()
    }

    fn text(&self) -> String {
        let config = ExtractionConfig {
            ocr_mode: OcrMode::Disabled,
            use_cache: false,
            ..ExtractionConfig::default()
        };
        extract_bytes_document_blocking(&self.pdf(), "application/pdf", &config)
            .expect("the built page extracts")
            .content
    }
}

/// Two-line labels in five columns; each column starts `step` pt lower than the one before.
fn drawing(step: f32, size: f32) -> Page {
    let mut page = Page::default();
    let mut labels = LABELS.split_whitespace().cycle();
    for row in 0..4 {
        for col in 0..5 {
            for line in 0..2 {
                let y = 700.0 - row as f32 * 20.0 - col as f32 * step - line as f32 * 9.5;
                page.line(72.0 + col as f32 * 90.0, y, labels.next().expect("cycle"), size);
            }
        }
    }
    page
}

/// Body lines of a manual, with a 2.5 pt note right of them, wrapped at three letters in a narrow box.
fn manual() -> Page {
    let mut page = Page::default();
    for (i, line) in MANUAL.iter().enumerate() {
        page.line(72.0, 700.0 - i as f32 * 12.0, line, 9.0);
    }
    let mut y = 703.0;
    for word in TINY.split_whitespace() {
        for piece in word.as_bytes().chunks(3) {
            let piece = std::str::from_utf8(piece).expect("ASCII");
            page.put(330.0, y, piece, 2.5);
            page.marks.push(piece.to_owned());
            y -= 2.5;
        }
    }
    page
}

/// Two columns of short tokens under the text, the right one drawn first: they open the rebuild gate
/// of a scan's layer.
fn add_hidden_marks(page: &mut Page) {
    for m in 0..5 {
        let (a, b) = (format!("{}A", m + 1), format!("{}B", m + 1));
        page.hidden("F1", 300.0, 482.0 - m as f32 * 30.0, &a, 11.0);
        page.hidden("F1", 100.0, 480.0 - m as f32 * 30.0, &b, 11.0);
        page.marks.extend([a, b]);
    }
}

/// The invisible text layer of a scan: a string for each word at its own box, so the baselines of one
/// printed line drift, and the boxes of two neighbours overlap by `overlap` pt.
fn scan(overlap: f32, drift: &[f32]) -> Page {
    let mut page = Page::default();
    for (i, line) in MANUAL.iter().enumerate() {
        let (mut x, y) = (72.0, 700.0 - i as f32 * 16.0);
        page.lines.push((*line).to_owned());
        for (k, word) in line.split_whitespace().enumerate() {
            let word_width = width(word, 9.0);
            page.hidden("F1", x, y + drift[(k + i) % drift.len()], word, word_width);
            x += word_width - overlap;
        }
    }
    add_hidden_marks(&mut page);
    page
}

/// A layer in a script whose letters `F2` shows from `base` on: touching strings of `letters` characters
/// on the baselines of `drift`. Each drawn line holds the characters of one manual line.
fn script_layer(base: u32, letters: usize, gap: f32, drift: &[f32]) -> Page {
    let mut page = Page {
        base,
        ..Page::default()
    };
    for (i, line) in MANUAL.iter().enumerate() {
        let (mut x, y) = (72.0, 700.0 - i as f32 * 16.0);
        let codes: Vec<char> = line
            .chars()
            .filter(char::is_ascii_alphabetic)
            .map(|c| c.to_ascii_uppercase())
            .collect();
        let shown = |c: &char| char::from_u32(base + u32::from(*c) - u32::from('A')).expect("a letter of the script");
        let mut drawn = Vec::new();
        for (k, part) in codes.chunks_exact(letters).enumerate() {
            let text: String = part.iter().collect();
            drawn.push(part.iter().map(shown).collect::<String>());
            let part_width = width(&text, 9.0);
            page.hidden("F2", x, y + drift[(k + i) % drift.len()], &text, part_width);
            x += part_width + gap;
        }
        page.lines.push(drawn.join(" "));
    }
    add_hidden_marks(&mut page);
    page
}

/// The drawn lines of a layer with no space between its strings.
fn unspaced(lines: &[String]) -> Vec<String> {
    lines.iter().map(|line| line.replace(' ', "")).collect()
}

fn counts<'a>(words: impl Iterator<Item = &'a str>) -> HashMap<&'a str, usize> {
    words.fold(HashMap::new(), |mut counts, word| {
        *counts.entry(word).or_insert(0) += 1;
        counts
    })
}

/// The tokens of `text` without the rules and the column bars of a table.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace()
        .filter(|word| !word.chars().all(|c| matches!(c, '|' | '-')))
}

/// Every drawn word is a token of its own, and no other token appears but the marks.
fn assert_words(page: &Page, text: &str) {
    let drawn = counts(page.lines.iter().flat_map(|line| line.split_whitespace()));
    let mut read = counts(words(text));
    for mark in &page.marks {
        if let Some(count) = read.get_mut(mark.as_str()) {
            *count -= 1;
        }
    }
    read.retain(|_, count| *count > 0);
    assert_eq!(read, drawn, "{text}");
}

/// Every drawn line comes out inside one output line, its words in order.
fn assert_lines(lines: &[String], text: &str) {
    let read: Vec<String> = text
        .lines()
        .map(|line| format!(" {} ", line.split_whitespace().collect::<Vec<_>>().join(" ")))
        .collect();
    for line in lines {
        assert!(
            read.iter().any(|out| out.contains(&format!(" {line} "))),
            "{line:?} is broken in:\n{text}"
        );
    }
}

#[test]
fn short_marks_do_not_join_the_labels_of_a_drawing() {
    for (step, size) in [(3.5, 8.0), (2.6, 8.0), (4.5, 10.0)] {
        let mut page = drawing(step, size);
        page.add_marks();
        assert_words(&page, &page.text());
    }
}

#[test]
fn short_marks_change_no_word_of_the_page() {
    let mut page = drawing(3.5, 8.0);
    let plain = page.text();
    page.add_marks();
    let marked = page.text();
    let mut read = counts(words(&marked));
    for mark in &page.marks {
        *read.get_mut(mark.as_str()).expect("each mark is read") -= 1;
    }
    read.retain(|_, count| *count > 0);
    assert_eq!(read, counts(words(&plain)), "{marked}");
}

#[test]
fn text_in_a_narrow_box_does_not_join_the_body_lines() {
    let page = manual();
    let text = page.text();
    assert_lines(&page.lines, &text);
    assert_words(&page, &text);
}

#[test]
fn touching_words_of_an_ocr_layer_stay_apart() {
    let page = scan(0.0, &[0.0, 1.8]);
    assert_words(&page, &page.text());
}

#[test]
fn overlapping_words_of_an_ocr_layer_keep_their_line() {
    let page = scan(0.6, &DRIFT);
    let text = page.text();
    assert_words(&page, &text);
    assert_lines(&page.lines, &text);
}

/// Many scanners write the text layer into a Form XObject.
#[test]
fn an_ocr_layer_inside_a_form_is_rebuilt() {
    let mut page = scan(0.6, &DRIFT);
    page.in_form = true;
    let text = page.text();
    assert_words(&page, &text);
    assert_lines(&page.lines, &text);
}

/// The quote operator shows a string as `Tj` does, after a move to the next line. With no leading set, the string
/// stays at its place.
#[test]
fn an_ocr_layer_shown_with_the_quote_operator_is_rebuilt() {
    let mut page = scan(0.6, &DRIFT);
    for op in &mut page.ops {
        *op = op.replace(") Tj ET", ") ' ET");
    }
    let text = page.text();
    assert_words(&page, &text);
    assert_lines(&page.lines, &text);
}

#[test]
fn an_ocr_layer_in_chinese_or_thai_gets_no_space() {
    for base in [0x4E00, 0x0E01] {
        let page = script_layer(base, 2, 0.0, &DRIFT);
        assert_lines(&unspaced(&page.lines), &page.text());
    }
}

#[test]
fn an_ocr_layer_in_fullwidth_forms_gets_no_space() {
    let page = script_layer(0xFF21, 2, 0.0, &DRIFT);
    assert_lines(&unspaced(&page.lines), &page.text());
}

/// Korean writes spaces between words, but a Hangul seam keeps the rebuild's test of half the font
/// size, as Han does: touching strings stay joined, and strings a wider gap apart get a space.
#[test]
fn a_korean_ocr_layer_gets_a_space_only_at_a_wide_gap() {
    let touching = script_layer(0xAC00, 3, 0.0, &STEP);
    assert_lines(&unspaced(&touching.lines), &touching.text());

    let apart = script_layer(0xAC00, 3, 6.0, &STEP);
    assert_lines(&apart.lines, &apart.text());
}

/// Arabic and Hebrew write spaces between words, so touching words of their layers stay apart. The
/// check reads each word in either direction: the order of the letters is not the subject here.
#[test]
fn touching_words_of_a_right_to_left_ocr_layer_stay_apart() {
    for base in [0x0628, 0x05D0] {
        let page = script_layer(base, 4, 0.0, &STEP);
        let text = page.text();
        let either_way = |word: &str| {
            let reversed: String = word.chars().rev().collect();
            word.to_owned().min(reversed)
        };
        let mut drawn: Vec<String> = page
            .lines
            .iter()
            .flat_map(|l| l.split_whitespace())
            .map(either_way)
            .collect();
        let mut read: Vec<String> = text
            .split_whitespace()
            .filter(|word| !page.marks.iter().any(|mark| mark == word))
            .map(either_way)
            .collect();
        drawn.sort();
        read.sort();
        assert_eq!(read, drawn, "{text}");
    }
}

/// `text` with each letter and acute accent that has a precomposed form written as that form.
fn composed(text: &str) -> String {
    "aceglmnoprsuwyz"
        .chars()
        .zip(
            "\u{E1}\u{107}\u{E9}\u{1F5}\u{13A}\u{1E3F}\u{144}\u{F3}\u{1E55}\u{155}\u{15B}\u{FA}\u{1E83}\u{FD}\u{17A}"
                .chars(),
        )
        .fold(text.to_owned(), |text, (letter, accented)| {
            text.replace(&format!("{letter}\u{301}"), &accented.to_string())
        })
}

/// An accent shown as a string of its own stays on its letter, and the words around it stay apart.
#[test]
fn a_combining_mark_of_an_ocr_layer_stays_on_its_letter() {
    let mut page = Page {
        base: 0x0301,
        ..Page::default()
    };
    for (i, line) in MANUAL.iter().enumerate() {
        let (mut x, y) = (72.0, 700.0 - i as f32 * 16.0);
        let mut drawn = Vec::new();
        for (k, word) in line.split_whitespace().enumerate() {
            let word_width = width(word, 9.0);
            let rise = DRIFT[(k + i) % DRIFT.len()];
            page.hidden("F1", x, y + rise, word, word_width);
            let last = advance(word.chars().next_back().expect("a word")) * 0.009;
            page.hidden("F2", x + word_width - last, y + rise, "A", last);
            drawn.push(format!("{word}\u{0301}"));
            x += word_width;
        }
        page.lines.push(drawn.join(" "));
    }
    add_hidden_marks(&mut page);
    // The text can hold a letter and its accent composed or not.
    let lines: Vec<String> = page.lines.iter().map(|line| composed(line)).collect();
    let text = composed(&page.text());
    assert_lines(&lines, &text);
}

/// A drawn page of words is not rebuilt, so a word drawn in two strings with a small gap, the second a
/// little higher, stays one word.
#[test]
fn a_word_of_a_drawing_in_two_pieces_stays_whole() {
    let mut page = drawing(3.5, 8.0);
    page.lines.push("Harbour".to_owned());
    page.put(72.0, 400.0, "Har", 8.0);
    page.put(72.0 + width("Har", 8.0) + 0.6, 401.8, "bour", 8.0);
    page.add_marks();
    assert_words(&page, &page.text());
}

/// The words lost before this change on each page of `pieces_of_words_keep_their_words`, by the word
/// gaps of 1.5, 2, 2.5, 3 and 4 pt: letters in a string (0 is a whole word), uneven baselines, render
/// mode.
const LOST_BEFORE: [(usize, bool, u8, [usize; 5]); 16] = [
    (1, false, 0, [0, 0, 0, 0, 0]),
    (1, false, 3, [0, 0, 0, 0, 0]),
    (1, true, 0, [13, 11, 10, 8, 8]),
    (1, true, 3, [13, 11, 10, 8, 8]),
    (2, false, 0, [0, 0, 0, 0, 0]),
    (2, false, 3, [9, 9, 9, 9, 9]),
    (2, true, 0, [11, 4, 4, 4, 4]),
    (2, true, 3, [8, 4, 4, 4, 4]),
    (3, false, 0, [0, 0, 0, 0, 0]),
    (3, false, 3, [4, 4, 4, 4, 4]),
    (3, true, 0, [10, 1, 1, 1, 1]),
    (3, true, 3, [6, 1, 1, 1, 1]),
    (0, false, 0, [27, 6, 0, 0, 0]),
    (0, false, 3, [0, 0, 0, 0, 0]),
    (0, true, 0, [12, 2, 0, 0, 0]),
    (0, true, 3, [2, 0, 0, 0, 0]),
];

/// Four lines of the manual, each word cut into strings of `letters` letters, each string placed at its
/// advance. The baselines are level or uneven, and the words `gap` pt apart.
fn pieces(letters: usize, uneven: bool, mode: u8, gap: f64) -> Page {
    // Every capital of these lines is taken at one advance.
    // In double precision: a hundredth of a point decides what the span assembler joins.
    let advance_of = |text: &str| {
        let units: f64 = text
            .chars()
            .map(|c| {
                if c.is_ascii_uppercase() {
                    667.0
                } else {
                    f64::from(advance(c))
                }
            })
            .sum();
        units * 0.009
    };
    let mut page = Page::default();
    let put = |page: &mut Page, x: f64, y: f64, text: &str| {
        page.ops
            .push(format!("BT {mode} Tr /F1 9 Tf 1 0 0 1 {x:.2} {y:.2} Tm ({text}) Tj ET"));
    };
    for (i, line) in MANUAL[4..8].iter().enumerate() {
        page.lines.push((*line).to_owned());
        let (mut x, mut k) = (72.0, 0);
        for (n, word) in line.split_whitespace().enumerate() {
            let step = if letters == 0 { word.len() } else { letters };
            for piece in word.as_bytes().chunks(step) {
                let piece = std::str::from_utf8(piece).expect("ASCII");
                let rise = if uneven {
                    [0.0, 1.8][(n + i) % 2] + [0.0, 1.0, -0.6][k % 3]
                } else {
                    0.0
                };
                put(&mut page, x, 700.0 - i as f64 * 16.0 + rise, piece);
                x += advance_of(piece);
                k += 1;
            }
            x += gap;
        }
    }
    for m in 0..5 {
        let (a, b) = (format!("{}A", m + 1), format!("{}B", m + 1));
        put(&mut page, 300.0, 402.0 - f64::from(m) * 30.0, &a);
        put(&mut page, 100.0, 400.0 - f64::from(m) * 30.0, &b);
        page.marks.extend([a, b]);
    }
    page
}

/// A string can be a piece of a word, in a drawing or in a text layer. No page of this kind loses more
/// words than it did before.
#[test]
fn pieces_of_words_keep_their_words() {
    let mut worse = Vec::new();
    for (letters, uneven, mode, before) in LOST_BEFORE {
        for (gap, most) in [1.5, 2.0, 2.5, 3.0, 4.0].into_iter().zip(before) {
            let page = pieces(letters, uneven, mode, gap);
            let text = page.text();
            let mut read = counts(words(&text));
            let lost: usize = counts(page.lines.iter().flat_map(|line| line.split_whitespace()))
                .into_iter()
                .map(|(word, count)| count.saturating_sub(read.remove(word).unwrap_or(0)))
                .sum();
            if lost > most {
                worse.push(format!(
                    "letters {letters} uneven {uneven} mode {mode} gap {gap}: lost {lost}, before {most}\n{text}"
                ));
            }
        }
    }
    assert!(worse.is_empty(), "{}", worse.join("\n"));
}

/// An OCR layer can hold a quote, a hyphen or a slash as a string of its own, which stays on its word.
#[test]
fn a_mark_that_touches_its_words_gets_no_space() {
    for mark in ["-", "/", "\"", "'"] {
        let mut page = scan(0.6, &DRIFT);
        let (x, y) = (72.0, 500.0);
        let first = width("mail", 9.0);
        page.hidden("F1", x, y, "mail", first);
        page.hidden("F1", x + first, y + 1.8, mark, width(mark, 9.0));
        page.hidden("F1", x + first + width(mark, 9.0), y + 3.6, "room", width("room", 9.0));
        page.lines.push(format!("mail{mark}room"));
        assert_words(&page, &page.text());
    }
}

/// A drawn page with a few invisible strings is not an OCR layer.
#[test]
fn a_page_with_few_invisible_bytes_is_not_an_ocr_layer() {
    let mut page = drawing(3.5, 8.0);
    page.ops.push("BT 3 Tr ET".to_owned());
    page.line(72.0, 400.0, "Scanned stamp of the office", 8.0);
    page.ops.push("BT 0 Tr ET".to_owned());
    page.add_marks();
    assert_words(&page, &page.text());
}
