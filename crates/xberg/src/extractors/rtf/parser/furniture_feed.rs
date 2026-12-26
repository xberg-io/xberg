//! How the text pass feeds the header and footer captures.

use super::TextParser;
use crate::extractors::rtf::parser::control_word::skip_unicode_fallback;
use std::iter::Peekable;
use std::str::Chars;

impl TextParser {
    /// Whether header or footer text read now belongs to the capture.
    pub(super) fn captures_text(&self) -> bool {
        self.furniture.capturing()
            && !self.furniture.is_skipping()
            && !self.is_deleted()
            && !self.scope.hidden_stack.last().copied().unwrap_or(false)
    }

    pub(super) fn capture_furniture_text(&mut self, text: &str) {
        if self.captures_text() {
            self.furniture.append(text);
        }
    }

    /// Feed one control word to the header and footer captures. Inside a skipped header or
    /// footer the body dispatch never sees these words, so hidden and deleted state and the
    /// fallback characters of `\u` are tracked here.
    pub(super) fn capture_control_word(&mut self, word: &str, param: Option<i32>, chars: &mut Peekable<Chars<'_>>) {
        let depth = self.scope.group_depth;
        if (self.scope.expect_destination || self.scope.ignorable_pending)
            && self
                .furniture
                .skip_destination(word, self.scope.ignorable_pending, depth)
        {
            return;
        }
        if self.furniture.is_skipping() {
            return;
        }
        self.furniture.start(word, depth);
        if !self.furniture.capturing() {
            return;
        }
        let in_furniture = self.scope.furniture_depth > 0;
        match word {
            "v" | "plain" if in_furniture => {
                if let Some(hidden) = self.scope.hidden_stack.last_mut() {
                    *hidden = word == "v" && param.unwrap_or(1) != 0 && self.output.drop_hidden_text;
                }
            }
            "deleted" if in_furniture => {
                if let Some(deleted) = self.scope.deleted_stack.last_mut() {
                    *deleted = param.unwrap_or(1) != 0;
                }
            }
            "par" | "line" => self.capture_furniture_text("\n"),
            "cell" | "nestcell" => self.furniture.append("\t"),
            "row" | "nestrow" => self.furniture.end_row(),
            "tab" => self.capture_furniture_text("\t"),
            "bullet" => self.capture_furniture_text("\u{2022}"),
            "lquote" => self.capture_furniture_text("\u{2018}"),
            "rquote" => self.capture_furniture_text("\u{2019}"),
            "ldblquote" => self.capture_furniture_text("\u{201C}"),
            "rdblquote" => self.capture_furniture_text("\u{201D}"),
            "endash" => self.capture_furniture_text("\u{2013}"),
            "emdash" => self.capture_furniture_text("\u{2014}"),
            "u" => self.capture_unicode(param, chars),
            _ => {}
        }
    }

    fn capture_unicode(&mut self, param: Option<i32>, chars: &mut Peekable<Chars<'_>>) {
        let in_furniture = self.scope.furniture_depth > 0;
        if self.is_deleted() {
            if in_furniture && chars.peek().is_some_and(|next| !matches!(next, '\\' | '{' | '}')) {
                chars.next();
            }
            return;
        }
        if let Some(code_num) = param {
            let code_u = if code_num < 0 {
                (code_num + 65536) as u32
            } else {
                code_num as u32
            };
            if let Some(character) = char::from_u32(code_u) {
                self.capture_furniture_text(character.encode_utf8(&mut [0; 4]));
            }
        }
        if in_furniture {
            skip_unicode_fallback(chars, self.scope.uc_stack.last().copied().unwrap_or(1));
        }
    }
}
