//! The running facts about the span the fold is extending.

use super::TextSpan;

/// Letters and digits that make one side of a seam read as a word.
pub(super) const WORD_CHARS_OF_A_WORD: usize = 2;

/// What the fold knows about the span it is extending, kept as the span grows so that no merge
/// reads all of its text or widths again. ~keep
#[derive(Default)]
pub(super) struct FoldTally {
    /// Characters in the text of the span.
    pub(super) chars: usize,
    /// Whether the text holds an Arabic character.
    pub(super) has_arabic: bool,
    /// Whether the text holds a character other than whitespace.
    pub(super) has_ink: bool,
    /// Letters and digits after the last whitespace of the text, counted up to
    /// [`WORD_CHARS_OF_A_WORD`].
    pub(super) tail_word_chars: usize,
    /// Whether the text after its last whitespace holds `@` or `/`.
    pub(super) tail_is_address: bool,
    /// How many leading `char_widths` `summed_width` adds up.
    summed: usize,
    summed_width: f32,
}

impl FoldTally {
    pub(super) fn of(span: &TextSpan) -> Self {
        let mut tally = Self::default();
        tally.append(&span.text);
        tally
    }

    pub(super) fn append(&mut self, text: &str) {
        self.chars += counted_chars(text);
        self.has_arabic |= touches_arabic(text);
        self.has_ink = self.has_ink || read_chars(text).any(|c| !c.is_whitespace());

        let mut pieces = text.rsplit(char::is_whitespace);
        let tail = pieces.next().unwrap_or("");
        if pieces.next().is_some() {
            self.tail_word_chars = 0;
            self.tail_is_address = false;
        }
        let wanted = WORD_CHARS_OF_A_WORD - self.tail_word_chars;
        self.tail_word_chars += read_chars(tail).filter(|c| c.is_alphanumeric()).take(wanted).count();
        self.tail_is_address |= read_chars(tail).any(|c| matches!(c, '@' | '/'));
    }

    /// The sum of `widths[..end]`, added left to right. Across the merges of one span `end` only
    /// grows, and no merge changes a width before `end - 1`, so the sum up to there is kept. ~keep
    pub(super) fn width_before(&mut self, widths: &[f32], end: usize) -> f32 {
        let last = end - 1;
        for &width in &widths[self.summed..last] {
            self.summed_width += width;
        }
        self.summed = last;
        self.summed_width + widths[last]
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static COUNTED_CHARS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static READ_CHARS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The characters of `text`, each one counted in tests as it is read.
fn read_chars(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars().inspect(|_| {
        #[cfg(test)]
        READ_CHARS.with(|total| total.set(total.get() + 1));
    })
}

pub(super) fn counted_chars(text: &str) -> usize {
    let count = text.chars().count();
    #[cfg(test)]
    COUNTED_CHARS.with(|total| total.set(total.get() + count));
    count
}

fn touches_arabic(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}' | '\u{08A0}'..='\u{08FF}'))
}
