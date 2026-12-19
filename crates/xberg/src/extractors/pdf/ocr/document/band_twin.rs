//! The twin of a framed native row on a margin-only page: an OCR row that reads the marks at the ends of the
//! native row (`***** Title *****`) as extra letters. The rule reads geometry only. The read has extra words
//! at both ends of the native letters. Every extra word lies over the native marks of its side, and the extra
//! words of a side cover most of its run of marks. A mark that the read keeps as a mark, such as the star of
//! `* Signature: ____`, is no extra word, so that side is no frame. Then the native row prints and the OCR row
//! leaves. ~keep

use crate::types::internal::{InternalDocument, OcrWordBox, OcrWordLine};

/// The share of the shorter height that a word and the native row must share. ~keep
const LINE_SHARE: f32 = 0.5;
/// The share of the width of a word that must lie over mark glyphs. ~keep
const COVER_SHARE: f32 = 0.5;
/// How far a word may reach past the mark run of its side, in mean widths of a mark. ~keep
const RUN_SLACK: f32 = 0.5;
/// The share of the mark run of a side that its extra words must cover together. Marks read as letters leave
/// letters over the whole run; a real word printed over a part of it leaves the rest bare. ~keep
const RUN_SHARE: f32 = 0.6;

/// One glyph of a native row: its character and its box as fractions of the page, `y0` below `y1`. ~keep
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NativeGlyph {
    pub(crate) ch: char,
    pub(crate) x0: f32,
    pub(crate) x1: f32,
    pub(crate) y0: f32,
    pub(crate) y1: f32,
}

impl NativeGlyph {
    /// The glyph of a character set at (`x`, `y`) with a size of `width` by `height` points, from the bottom left
    /// of a page of `page_width` by `page_height`. A space gives none: its box is no mark of a frame. ~keep
    pub(crate) fn of_page_char(
        ch: char,
        (x, y, width, height): (f32, f32, f32, f32),
        (page_width, page_height): (f32, f32),
    ) -> Option<Self> {
        (!ch.is_whitespace()).then(|| Self {
            ch,
            x0: x / page_width,
            x1: (x + width) / page_width,
            y0: y / page_height,
            y1: (y + height) / page_height,
        })
    }
}

/// A native line of the page with its glyphs, and its letters and digits in lowercase. The evidence is the
/// key of the row: a PDF may leave out the spaces of a line that it sets with a wide gap. ~keep
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NativeLine {
    pub(crate) evidence: String,
    pub(crate) glyphs: Vec<NativeGlyph>,
}

impl NativeLine {
    pub(crate) fn new(glyphs: Vec<NativeGlyph>) -> Self {
        let evidence = evidence(&glyphs.iter().map(|glyph| glyph.ch).collect::<String>()).collect();
        Self { evidence, glyphs }
    }

    /// The lines of a page from its glyphs in reading order. A glyph starts a new line when it shares less than
    /// half of the shorter height with the line, or lies left of the glyph before it. ~keep
    pub(crate) fn rows_of(glyphs: Vec<NativeGlyph>) -> Vec<Self> {
        let mut rows: Vec<Vec<NativeGlyph>> = Vec::new();
        for glyph in glyphs {
            let same_line = rows.last().is_some_and(|row| {
                let (y0, y1) = row.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(y0, y1), g| {
                    (y0.min(g.y0), y1.max(g.y1))
                });
                let shorter = (glyph.y1 - glyph.y0).min(y1 - y0);
                let after = row.last().is_some_and(|last| glyph.x0 >= last.x0);
                after && shorter > 0.0 && overlap(glyph.y0, glyph.y1, y0, y1) >= LINE_SHARE * shorter
            });
            match rows.last_mut() {
                Some(row) if same_line => row.push(glyph),
                _ => rows.push(vec![glyph]),
            }
        }
        rows.into_iter().map(Self::new).collect()
    }
}

/// One OCR word and its box in the frame of the native glyphs: fractions of the page, `y0` below `y1`. ~keep
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BandWord {
    pub(crate) text: Box<str>,
    pub(crate) x0: f32,
    pub(crate) x1: f32,
    pub(crate) y0: f32,
    pub(crate) y1: f32,
}

impl BandWord {
    /// The word of a hOCR box. The box counts from the top of the page; the native glyphs count from the
    /// bottom. ~keep
    fn of(word: &OcrWordBox) -> Self {
        let [left, top, right, bottom] = word.bounds;
        Self {
            text: word.text.clone(),
            x0: left,
            x1: right,
            y0: 1.0 - bottom,
            y1: 1.0 - top,
        }
    }
}

/// The boxes of one page for the twin rule: its native lines, and the words of its OCR lines by line key. ~keep
#[derive(Debug, Default)]
pub(crate) struct BandGeometry {
    native: Vec<NativeLine>,
    ocr: ahash::AHashMap<String, Vec<BandWord>>,
}

/// The characters of a text that count as the evidence of a row: letters and digits, in lowercase. ~keep
fn evidence(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
}

impl BandGeometry {
    /// The geometry of `page` (every page when `None`): `native` is the native lines of the page, and `doc`
    /// holds the OCR read. A line of the read is found by the key of its words, so a read line that is not
    /// the words of an hOCR line has no boxes. ~keep
    pub(crate) fn new(native: Vec<NativeLine>, doc: Option<&InternalDocument>, page: Option<u32>) -> Self {
        let mut ocr = ahash::AHashMap::new();
        let lines = doc
            .into_iter()
            .flat_map(|doc| &doc.ocr_word_lines)
            .filter(|line| page.is_none_or(|page| line.page == Some(page)));
        for line in lines {
            let text = line.words.iter().map(|word| &*word.text).collect::<Vec<_>>().join(" ");
            ocr.entry(super::line_key(&text))
                .or_insert_with(|| line.words.iter().map(BandWord::of).collect());
        }
        Self { native, ocr }
    }

    /// The native line that holds the letters and digits of the row `key`, when the page has one. ~keep
    pub(crate) fn native_row(&self, key: &str) -> Option<&NativeLine> {
        let wanted: String = evidence(key).collect();
        self.native.iter().find(|row| row.evidence == wanted)
    }

    /// The words of the OCR line with the key, when the read has them. ~keep
    pub(crate) fn ocr_words(&self, key: &str) -> Option<&[BandWord]> {
        self.ocr.get(key).map(Vec::as_slice)
    }
}

/// The word lines of an hOCR read for the band pass of `page`. A backend rotation leaves their boxes in the
/// frame of the rotated image, so a read with a rotation gives none. ~keep
pub(crate) fn unrotated_word_lines(
    document: &InternalDocument,
    metadata: &crate::types::Metadata,
    page: u32,
) -> Vec<OcrWordLine> {
    if super::resolved_ocr_correction_degrees(metadata).is_some_and(|degrees| degrees != 0) {
        return Vec::new();
    }
    document
        .ocr_word_lines
        .iter()
        .map(|line| OcrWordLine {
            page: Some(page),
            words: line.words.clone(),
        })
        .collect()
}

/// The length of the overlap of two ranges. ~keep
fn overlap(a0: f32, a1: f32, b0: f32, b1: f32) -> f32 {
    (a1.min(b1) - a0.max(b0)).max(0.0)
}

/// The glyphs of a row that are no letter, digit or space, before its first and after its last letter or
/// digit. ~keep
fn end_marks(glyphs: &[NativeGlyph]) -> (Vec<&NativeGlyph>, Vec<&NativeGlyph>) {
    let Some(first) = glyphs.iter().position(|glyph| glyph.ch.is_alphanumeric()) else {
        return (Vec::new(), Vec::new());
    };
    let last = glyphs
        .iter()
        .rposition(|glyph| glyph.ch.is_alphanumeric())
        .unwrap_or(first);
    fn marks(part: &[NativeGlyph]) -> Vec<&NativeGlyph> {
        part.iter().filter(|glyph| !glyph.ch.is_whitespace()).collect()
    }
    (marks(&glyphs[..first]), marks(&glyphs[last + 1..]))
}

/// Splits the words of an OCR line into the words that hold only extra letters before the native letters and
/// after them. The letters and digits of the native row stand whole, in order and next to each other in the
/// read. The extra characters are letters. No word holds an extra letter and a native one. `None` for a read
/// with no extra letter. ~keep
fn extra_words(words: &[BandWord], core: &[char]) -> Option<(Vec<usize>, Vec<usize>)> {
    let letters: Vec<(char, usize)> = words
        .iter()
        .enumerate()
        .flat_map(|(at, word)| evidence(&word.text).map(move |c| (c, at)))
        .collect();
    if core.is_empty() || letters.len() <= core.len() {
        return None;
    }
    (0..=letters.len() - core.len()).find_map(|start| {
        let (head, rest) = letters.split_at(start);
        let (window, tail) = rest.split_at(core.len());
        if !window.iter().map(|(c, _)| c).eq(core) || !head.iter().chain(tail).all(|(c, _)| c.is_alphabetic()) {
            return None;
        }
        let owners = |part: &[(char, usize)]| {
            let mut owners: Vec<usize> = part.iter().map(|(_, at)| *at).collect();
            owners.dedup();
            owners
        };
        let (head_words, tail_words) = (owners(head), owners(tail));
        let straddles = window
            .iter()
            .any(|(_, at)| head_words.contains(at) || tail_words.contains(at));
        (!straddles).then_some((head_words, tail_words))
    })
}

/// Whether `word` is a read of the `marks` of one side of `glyphs`: it shares at least half of the shorter
/// height with the row, it lies inside the mark run give or take half a mark, and at least half of its width
/// lies over mark glyphs. ~keep
fn word_over_marks(word: &BandWord, marks: &[&NativeGlyph], glyphs: &[NativeGlyph]) -> bool {
    let (Some(first), Some(last)) = (marks.first(), marks.last()) else {
        return false;
    };
    let width = word.x1 - word.x0;
    let row_y0 = glyphs.iter().map(|glyph| glyph.y0).fold(f32::INFINITY, f32::min);
    let row_y1 = glyphs.iter().map(|glyph| glyph.y1).fold(f32::NEG_INFINITY, f32::max);
    let shorter = (word.y1 - word.y0).min(row_y1 - row_y0);
    if width <= 0.0 || shorter <= 0.0 || overlap(word.y0, word.y1, row_y0, row_y1) < LINE_SHARE * shorter {
        return false;
    }
    let slack = RUN_SLACK * marks.iter().map(|glyph| glyph.x1 - glyph.x0).sum::<f32>() / marks.len() as f32;
    if word.x0 < first.x0 - slack || word.x1 > last.x1 + slack {
        return false;
    }
    let covered: f32 = marks
        .iter()
        .map(|glyph| overlap(word.x0, word.x1, glyph.x0, glyph.x1))
        .sum();
    covered >= COVER_SHARE * width
}

/// Whether the extra `words` of one side, together, cover at least `RUN_SHARE` of the run of its `marks`. ~keep
fn words_cover_run(words: &[&BandWord], marks: &[&NativeGlyph]) -> bool {
    let (Some(first), Some(last)) = (marks.first(), marks.last()) else {
        return false;
    };
    let mut spans: Vec<(f32, f32)> = words
        .iter()
        .map(|word| (word.x0.max(first.x0), word.x1.min(last.x1)))
        .filter(|(x0, x1)| x1 > x0)
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut covered = 0.0;
    let mut reached = f32::NEG_INFINITY;
    for (x0, x1) in spans {
        covered += (x1 - x0.max(reached)).max(0.0);
        reached = reached.max(x1);
    }
    covered >= RUN_SHARE * (last.x1 - first.x0)
}

/// Whether the extra words `at` of one side of `words` are a read of the `marks` of that side. A side with no
/// extra word is no read of marks: the marks of a frame are the run that its extra words cover. ~keep
fn side_reads_marks(words: &[BandWord], at: &[usize], marks: &[&NativeGlyph], glyphs: &[NativeGlyph]) -> bool {
    let extra: Vec<&BandWord> = at.iter().map(|at| &words[*at]).collect();
    !extra.is_empty() && extra.iter().all(|word| word_over_marks(word, marks, glyphs)) && words_cover_run(&extra, marks)
}

/// Whether the OCR line `words` is the native row `glyphs` with letters added over its end marks. Both ends
/// must hold extra words over marks. A read that spells the marks of one end only is no frame: a label before
/// a rule has the word of the form over the rule, and its own leading mark stays a mark in the read. ~keep
pub(crate) fn reads_end_marks_as_letters(words: &[BandWord], glyphs: &[NativeGlyph]) -> bool {
    let (head_marks, tail_marks) = end_marks(glyphs);
    let core: Vec<char> = evidence(&glyphs.iter().map(|glyph| glyph.ch).collect::<String>()).collect();
    let Some((head_words, tail_words)) = extra_words(words, &core) else {
        return false;
    };
    side_reads_marks(words, &head_words, &head_marks, glyphs)
        && side_reads_marks(words, &tail_words, &tail_marks, glyphs)
}
