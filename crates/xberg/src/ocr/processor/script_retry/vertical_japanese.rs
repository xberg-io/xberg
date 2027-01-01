use std::collections::BTreeMap;

use super::{
    Merged, ModelSet, OcrError, Outcome, Pass, RetryStage, TsvWord, VERTICAL_JAPANESE_MODEL, VERTICAL_PSM, mean_conf,
    read_retry_words, script_letter,
};

pub(super) fn read(
    image: &xberg_tesseract::Pix,
    pass: &Pass<'_>,
    models: &ModelSet,
    first: &[TsvWord],
) -> Result<Option<Outcome>, OcrError> {
    if !first_read_candidate(first, pass.config.psm) {
        return Ok(None);
    }
    let Some(words) = read_retry_words(image, pass, models, RetryStage::Han, VERTICAL_PSM)? else {
        return Ok(None);
    };
    Ok(accept(words).and_then(|mut merged| {
        preserve_readable_lines(first, &mut merged).then_some(Outcome {
            script: "Japanese".into(),
            model: VERTICAL_JAPANESE_MODEL,
            merged,
            khmer_supplement: None,
        })
    }))
}

pub(super) fn first_read_candidate(first: &[TsvWord], psm: u8) -> bool {
    if psm == 11 {
        return sparse_glyph_noise(first);
    }
    has_noisy_columns(first)
}

// Sparse segmentation splits vertical columns into mostly square, isolated ink clusters. ~keep
fn sparse_glyph_noise(words: &[TsvWord]) -> bool {
    // Column rules and reads run along or across a column are strokes, not glyph clusters, so they
    // count neither for nor against the square share (ruled Meiji pages, #3587). ~keep
    let glyphs: Vec<_> = words.iter().filter(|word| !stroke_shaped(word)).collect();
    if glyphs.len() < 30 {
        return false;
    }
    let readable = words.iter().filter(|word| readable(word)).count();
    if readable * 10 >= words.len() {
        return false;
    }
    // A cluster that spans two or three stacked glyphs is taller than square; on a dense page a
    // third of them are, so two thirds of the clusters being near square marks the column field
    // (#3587). ~keep
    let near_square = glyphs
        .iter()
        .filter(|word| word.height > 0 && 3 * word.height <= 5 * word.width && 5 * word.width <= 9 * word.height)
        .count();
    // How many clusters merge stacked glyphs depends on the engine's layout analysis, but none of them
    // gets wider than a glyph, as the words of horizontal text do. ~keep
    let not_wide = glyphs
        .iter()
        .filter(|word| word.height > 0 && 5 * word.width <= 9 * word.height)
        .count();
    near_square * 3 >= glyphs.len() * 2 || not_wide * 4 >= glyphs.len() * 3
}

fn stroke_shaped(word: &TsvWord) -> bool {
    word.width >= 3 * word.height || word.height >= 3 * word.width
}

fn has_noisy_columns(first: &[TsvWord]) -> bool {
    let mut groups = BTreeMap::new();
    for word in first {
        groups.entry(word.line_key).or_insert_with(Vec::new).push(word);
    }
    let mut tall = 0;
    for line in groups.values() {
        let left = line.iter().map(|word| word.left).min().unwrap_or(0);
        let right = line.iter().map(|word| word.right()).max().unwrap_or(0);
        let top = line.iter().map(|word| word.top).min().unwrap_or(0);
        let bottom = line.iter().map(|word| word.bottom()).max().unwrap_or(0);
        if right > left && bottom - top >= 2 * (right - left) {
            tall += 1;
        } else if line
            .iter()
            .filter(|word| word.conf >= 80.0 && word.text.chars().all(char::is_alphanumeric))
            .count()
            >= 3
        {
            return false;
        }
    }
    tall >= 6 && tall * 2 > groups.len()
}

fn preserve_readable_lines(first: &[TsvWord], merged: &mut Merged) -> bool {
    let mut protected: Vec<_> = super::lines_of(first.to_vec())
        .into_iter()
        .filter(|line| {
            line.right - line.left >= 2 * (line.bottom - line.top)
                && (line.words.iter().filter(|word| readable(word)).count() >= 3
                    || line
                        .words
                        .iter()
                        .all(|word| word.conf >= 90.0 && super::is_protected_text(super::core(&word.text))))
        })
        .collect();
    if protected.is_empty() {
        return true;
    }
    // A retry can hallucinate vertical glyphs on a readable horizontal line. ~keep
    for line in &mut merged.lines {
        line.retain(|word| {
            !protected.iter().any(|primary| {
                primary.left < word.right()
                    && primary.right > word.left
                    && 2 * super::y_overlap(primary.top, primary.bottom, word) >= word.height
            })
        });
    }
    merged.lines.retain(|line| !line.is_empty());
    let Some(top) = merged.words().map(|word| word.top).min() else {
        return false;
    };
    let bottom = merged.words().map(TsvWord::bottom).max().unwrap_or(top);
    let next_block = merged.words().map(|word| word.line_key.0).max().unwrap_or(0) + 1;
    let mut before = Vec::new();
    let mut after = Vec::new();
    let mut inside = Vec::new();
    for line in &mut protected {
        let target = if line.bottom <= top {
            &mut before
        } else if line.top >= bottom {
            &mut after
        } else if line.words.iter().filter(|word| readable(word)).count() >= 3 {
            // Readable horizontal text crossing the retry's columns: the page is not vertical
            // Japanese and the first read stands. ~keep
            return false;
        } else {
            // A fragment inside the columns is a leftover of the first read's misread of them,
            // not horizontal text; it keeps its place in the column order instead of refusing
            // the whole read (ruled Meiji pages, #3587). ~keep
            &mut inside
        };
        for word in &mut line.words {
            word.line_key.0 += next_block;
        }
        target.push(std::mem::take(&mut line.words));
    }
    for mut line in inside {
        let left = line.iter().map(|word| word.left).min().unwrap_or(0);
        let index = merged
            .lines
            .iter()
            .position(|column| column.first().is_some_and(|word| word.left < left))
            .unwrap_or(merged.lines.len());
        merged.lines.insert(index, std::mem::take(&mut line));
    }
    before.append(&mut merged.lines);
    before.append(&mut after);
    merged.lines = before;
    true
}

fn readable(word: &TsvWord) -> bool {
    word.conf >= 80.0 && word.text.chars().count() >= 3 && word.text.chars().all(char::is_alphanumeric)
}

fn kana(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{3096}' | '\u{30a1}'..='\u{30fa}')
}

/// A line supports the vertical read when it carries [`SUPPORTED_LINE_MIN_JAPANESE`] Han or kana
/// characters, at least [`SUPPORTED_LINE_MIN_KANA`] of them kana, a Japanese majority, and this
/// much mean word confidence; [`SUPPORTED_LINES`] such lines carry the page. Fixed, never tuned
/// per page. ~keep
const SUPPORTED_LINE_MIN_JAPANESE: usize = 6;
const SUPPORTED_LINE_MIN_KANA: usize = 2;
const SUPPORTED_LINE_MIN_CONF: f64 = 40.0;
const SUPPORTED_LINES: usize = 3;

/// A page without three confident lines still reads as Japanese when its characters are this
/// overwhelmingly Han or kana, at least 60 and one tenth of the Japanese characters come from
/// words the engine is confident about, and it carries kana at all: dense Meiji columns are read word by word at low confidence, while
/// shapes read as glyphs on a page of noise gather no confident characters and a Chinese page has
/// no kana. Ten lines of the six-character minimum. ~keep
const CONFIDENT_PAGE_JAPANESE: usize = 60;
const JAPANESE_PER_CONFIDENT_CHARACTER: usize = 10;
const JAPANESE_SHARE_TO_LETTERS: usize = 4;
const LETTERS_PER_JAPANESE_SHARE: usize = 3;

fn accept(words: Vec<TsvWord>) -> Option<Merged> {
    let mut groups = BTreeMap::new();
    for word in words {
        groups.entry(word.line_key).or_insert_with(Vec::new).push(word);
    }
    // The level-5 TSV keys preserve Tesseract's right-to-left column order. ~keep
    let lines: Vec<_> = groups.into_values().collect();
    let mut supported = 0;
    let mut confident_japanese = 0;
    let mut japanese = 0;
    let mut kana_count = 0;
    let mut letters = 0;
    for line in &lines {
        let chars = line.iter().flat_map(|word| word.text.chars());
        let count = chars.clone().filter(|c| kana(*c) || script_letter("Han", *c)).count();
        let line_kana = chars.clone().filter(|c| kana(*c)).count();
        let alphabetic = chars.filter(|c| c.is_alphabetic()).count();
        if count >= SUPPORTED_LINE_MIN_JAPANESE
            && line_kana >= SUPPORTED_LINE_MIN_KANA
            && count * 2 > alphabetic
            && mean_conf(line) >= SUPPORTED_LINE_MIN_CONF
        {
            supported += 1;
        }
        confident_japanese += line
            .iter()
            .filter(|word| word.conf >= SUPPORTED_LINE_MIN_CONF)
            .flat_map(|word| word.text.chars())
            .filter(|c| kana(*c) || script_letter("Han", *c))
            .count();
        japanese += count;
        kana_count += line_kana;
        letters += alphabetic;
    }
    let japanese_page = japanese * JAPANESE_SHARE_TO_LETTERS >= letters * LETTERS_PER_JAPANESE_SHARE;
    let certain = japanese_page
        && (supported >= SUPPORTED_LINES
            || (confident_japanese >= CONFIDENT_PAGE_JAPANESE
                && confident_japanese >= japanese.div_ceil(JAPANESE_PER_CONFIDENT_CHARACTER)
                && kana_count >= SUPPORTED_LINE_MIN_KANA));
    certain.then_some(Merged {
        admitted: lines.len(),
        lines,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(line: u32, text: &str, conf: f64) -> TsvWord {
        TsvWord {
            line_key: (1, 1, line),
            left: 100 - i64::from(line) * 10,
            top: 0,
            width: 8,
            height: 40,
            conf,
            text: text.into(),
        }
    }

    #[test]
    fn requires_a_majority_of_vertical_lines_and_protects_readable_horizontal_text() {
        let mut lines: Vec<_> = (1..=6).map(|line| word(line, "t?", 20.0)).collect();
        assert!(has_noisy_columns(&lines));
        assert!(!has_noisy_columns(&lines[..5]));
        for (index, text) in ["Payment", "received", "today"].into_iter().enumerate() {
            let mut readable = word(7, text, 90.0);
            readable.left = index as i64 * 40;
            readable.width = 36;
            readable.height = 12;
            lines.push(readable);
        }
        assert!(!has_noisy_columns(&lines));
    }

    #[test]
    fn sparse_gate_rejects_readable_words_and_wide_boxes() {
        let mut words: Vec<_> = (1..=30).map(|line| word(line, "t?", 20.0)).collect();
        for word in &mut words {
            word.height = word.width;
        }
        assert!(first_read_candidate(&words, 11));
        for word in &mut words[..3] {
            word.text = "English".into();
            word.conf = 90.0;
        }
        assert!(!first_read_candidate(&words, 11));
        for word in &mut words {
            word.width *= 3;
            word.conf = 20.0;
        }
        assert!(!first_read_candidate(&words, 11));
    }

    #[test]
    fn sparse_gate_accepts_clusters_of_stacked_glyphs() {
        let mut words: Vec<_> = (1..=30).map(|line| word(line, "t?", 20.0)).collect();
        for word in &mut words {
            word.height = 18;
        }
        assert!(first_read_candidate(&words, 11));
        for word in &mut words[..8] {
            word.width = 40;
        }
        assert!(
            !first_read_candidate(&words, 11),
            "8 of 30 clusters are wider than a glyph"
        );
    }

    #[test]
    fn sparse_gate_ignores_column_rules_beside_square_glyph_noise() {
        let mut words: Vec<_> = (1..=30).map(|line| word(line, "t?", 20.0)).collect();
        for word in &mut words {
            word.height = word.width;
        }
        let rule = |line, width, height| TsvWord {
            width,
            height,
            ..word(line, "—", 20.0)
        };
        words.extend((31..=37).map(|line| rule(line, 8, 120)));
        words.extend((38..=42).map(|line| rule(line, 48, 4)));
        assert!(first_read_candidate(&words, 11));
        // A dense page merges glyphs into taller boxes; a third of the clusters may miss square
        // and the column field still stands (#3587). ~keep
        words.extend((43..=53).map(|line| rule(line, 20, 8)));
        assert!(first_read_candidate(&words, 11));
        // Past a third, the page is boxes wider than glyphs, not a column field. ~keep
        words.extend((54..=69).map(|line| rule(line, 20, 8)));
        assert!(!first_read_candidate(&words, 11));
    }

    #[test]
    fn short_horizontal_labels_and_numbers_survive_page_replacement() {
        for text in ["ID", "42", "A3"] {
            let mut label = word(1, text, 95.0);
            label.width = 24;
            label.height = 10;
            let mut retry = word(2, "流産における出血", 90.0);
            retry.top = 50;
            let mut merged = Merged {
                lines: vec![vec![retry]],
                admitted: 1,
                ..Default::default()
            };
            assert!(preserve_readable_lines(&[label], &mut merged));
            assert_eq!(merged.lines[0][0].text, text);
        }
    }

    #[test]
    fn requires_confident_kana_and_preserves_engine_column_order() {
        let page = |text, confidence| (1..=3).map(|line| word(line, text, confidence)).collect();
        assert!(accept(page("中國產業技術", 95.0)).is_none());
        assert!(accept(page("流産における出血", 30.0)).is_none());
        let mut words = page("流産における出血", 80.0);
        words[0].text = "はじめに流産".into();
        words[2].text = "おわりに出血".into();
        let merged = accept(words).unwrap();
        assert_eq!(merged.text(), "はじめに流産\n流産における出血\nおわりに出血");
    }

    #[test]
    fn rejects_diffuse_confident_japanese_characters() {
        let confident = "あ".repeat(300);
        let diffuse = "あ".repeat(8579);
        assert!(accept(vec![word(1, &confident, 60.0), word(2, &diffuse, 10.0)]).is_none());
    }

    #[test]
    fn requires_one_in_ten_confident_japanese_characters_on_the_page_fallback() {
        let confident = "あ".repeat(60);
        let page = |low_count| vec![word(1, &confident, 60.0), word(2, &"あ".repeat(low_count), 10.0)];
        assert!(accept(page(540)).is_some());
        assert!(accept(page(541)).is_none());
    }

    #[test]
    fn three_supported_lines_do_not_need_the_page_confidence_share() {
        let mut words: Vec<_> = (1..=3).map(|line| word(line, "あいうえおか", 60.0)).collect();
        words.push(word(4, &"あ".repeat(200), 10.0));
        assert_eq!(
            accept(words).expect("three supported lines carry the page").lines.len(),
            4
        );
    }

    #[test]
    fn admits_a_dense_column_field_through_its_confident_characters() {
        // Eight columns of eight kana read at low confidence on most of their rows: no line clears
        // the per-line confidence, but the page itself is overwhelmingly Japanese (#3587). ~keep
        let dense = |confidence| {
            let mut words = Vec::new();
            for line in 1..=8 {
                let mut lead = word(line, "流産における出血", confidence);
                lead.left = 0;
                words.push(lead);
                for stroke in 1..=20 {
                    let mut noise = word(line, "|", 10.0);
                    noise.left = i64::from(stroke) * 10;
                    words.push(noise);
                }
            }
            words
        };
        let merged = accept(dense(60.0)).expect("a dense Japanese column field is admitted");
        assert_eq!(merged.lines.len(), 8);
        // The same page without a confident character is a field of shapes read as glyphs. ~keep
        assert!(accept(dense(30.0)).is_none());
        // All Han with no kana is a Chinese page the Japanese model must not claim. ~keep
        let chinese: Vec<_> = (1..=8).map(|line| word(line, "中國產業技術論考", 95.0)).collect();
        assert!(accept(chinese).is_none());
    }

    #[test]
    fn keeps_a_fragment_inside_the_columns_and_refuses_a_readable_horizontal_line() {
        let column = |line, left, text: &str| TsvWord {
            line_key: (1, 1, line),
            left,
            top: 100,
            width: 40,
            height: 40,
            conf: 30.0,
            text: text.into(),
        };
        let fragment = TsvWord {
            line_key: (2, 1, 1),
            left: 30,
            top: 120,
            width: 60,
            height: 20,
            conf: 95.0,
            text: "RR".into(),
        };
        let mut merged = Merged {
            lines: vec![vec![column(1, 0, "流産に")], vec![column(2, 200, "出血")]],
            admitted: 2,
            ..Default::default()
        };
        assert!(preserve_readable_lines(&[fragment], &mut merged));
        assert!(merged.text().contains("RR"), "{:?}", merged.text());
        assert!(merged.text().contains("出血"), "{:?}", merged.text());

        // Three readable words inside the columns are real horizontal text, not a fragment. ~keep
        let heading: Vec<_> = ["Payment", "received", "today"]
            .into_iter()
            .enumerate()
            .map(|(index, text)| TsvWord {
                line_key: (3, 1, 1),
                left: 30 + index as i64 * 40,
                top: 120,
                width: 36,
                height: 12,
                conf: 95.0,
                text: text.into(),
            })
            .collect();
        let mut merged = Merged {
            lines: vec![vec![column(1, 200, "出血")]],
            admitted: 1,
            ..Default::default()
        };
        assert!(!preserve_readable_lines(&heading, &mut merged));
    }
}
