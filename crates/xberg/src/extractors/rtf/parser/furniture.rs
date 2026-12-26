//! Capture of running header and footer text while the text pass walks the document.

use super::text_extract::{FURNITURE_DESTINATIONS, SKIP_DESTINATIONS};

/// Separates the header or footer variants (`\\headerl`, `\\headerr`, ...) in a capture.
const VARIANT_BREAK: char = '\u{1e}';

#[derive(Default)]
pub(super) struct TextCapture {
    pub(super) active: bool,
    pub(super) depth: i32,
    /// Captured variants, each started by a header or footer control word and
    /// separated by [`VARIANT_BREAK`].
    text: String,
}

impl TextCapture {
    pub(super) fn start(&mut self, depth: i32) {
        if !self.text.is_empty() {
            self.text.push(VARIANT_BREAK);
        }
        self.active = true;
        self.depth = depth;
    }

    fn close_group(&mut self, group_depth: i32) {
        if self.active && group_depth < self.depth {
            self.active = false;
        }
    }

    /// The distinct non-empty variants, in order of first appearance.
    pub(super) fn variants(&self) -> Vec<String> {
        let mut distinct: Vec<String> = Vec::new();
        for variant in self.text.split(VARIANT_BREAK) {
            let variant = variant.trim();
            if !variant.is_empty() && !distinct.iter().any(|seen| seen == variant) {
                distinct.push(variant.to_string());
            }
        }
        distinct
    }

    pub(super) fn append(&mut self, text: &str) {
        if self.active {
            self.text.push_str(text);
        }
    }

    /// Append a space unless the capture is empty or already ends in whitespace.
    pub(super) fn append_space(&mut self) {
        if self.active && !self.text.is_empty() && !self.text.ends_with(char::is_whitespace) {
            self.text.push(' ');
        }
    }

    /// End the last cell of a table row.
    pub(super) fn end_row(&mut self) {
        if self.active {
            let kept = self.text.trim_end_matches('\t').len();
            self.text.truncate(kept);
            self.text.push('\n');
        }
    }
}

/// The header and footer captures, with their own skipped-destination depth: a running
/// header or footer is skipped by the body, but its text is still collected here, without
/// the destinations nested in it that hold no text.
#[derive(Default)]
pub(super) struct Furniture {
    pub(super) header: TextCapture,
    pub(super) footer: TextCapture,
    /// Group depth of the destination the captures ignore, or `0`.
    skip_depth: i32,
}

impl Furniture {
    pub(super) fn capturing(&self) -> bool {
        self.header.active || self.footer.active
    }

    pub(super) fn is_skipping(&self) -> bool {
        self.skip_depth > 0
    }

    /// Note a word in destination position. Returns `true` when its group holds nothing
    /// for a header or footer.
    pub(super) fn skip_destination(&mut self, word: &str, ignorable: bool, group_depth: i32) -> bool {
        let skip = ignorable || matches!(word, "fldinst" | "pict") || SKIP_DESTINATIONS.contains(&word);
        if skip && self.skip_depth == 0 {
            self.skip_depth = group_depth;
        }
        skip
    }

    /// Start a capture if `word` opens a header or footer.
    pub(super) fn start(&mut self, word: &str, group_depth: i32) {
        if !FURNITURE_DESTINATIONS.contains(&word) {
            return;
        }
        if word.starts_with("header") {
            self.header.start(group_depth);
        } else {
            self.footer.start(group_depth);
        }
    }

    pub(super) fn close_group(&mut self, group_depth: i32) {
        if group_depth < self.skip_depth {
            self.skip_depth = 0;
        }
        self.header.close_group(group_depth);
        self.footer.close_group(group_depth);
    }

    pub(super) fn append(&mut self, text: &str) {
        self.header.append(text);
        self.footer.append(text);
    }

    pub(super) fn append_space(&mut self) {
        self.header.append_space();
        self.footer.append_space();
    }

    pub(super) fn end_row(&mut self) {
        self.header.end_row();
        self.footer.end_row();
    }
}
