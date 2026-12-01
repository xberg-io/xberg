//! Tracked-deletion and hidden-text filtering for piece characters. ~keep

use super::{CELL_MARK, FIELD_BEGIN, FIELD_END, FIELD_SEPARATOR, PieceTableContext, chpx};

impl PieceTableContext<'_> {
    /// Whether the character ending at `fc` is hidden text the extraction leaves out
    /// (#3440). A piece's own `sprmCFVanish` replaces its CHPX run's. Each is resolved
    /// against the value the styles give the character, which is what the "like" and
    /// "unlike the style" operands refer to. A dropped character is handled like a tracked
    /// deletion by [`Self::keeps`], so fields stay balanced and table rows apart.
    pub(super) fn is_hidden(&self, fc: u32, piece_vanish: Option<chpx::Toggle>) -> bool {
        if self.include_hidden_text {
            return false;
        }
        let (styles, run) = self.scripts.hidden_text(fc);
        piece_vanish.or(run).map_or(styles, |toggle| toggle.apply(styles))
    }

    /// Whether a character stays in the text. A tracked deletion drops it, except for field
    /// markers, which keep begin/separator/end balanced so a half-deleted field cannot leak its
    /// instruction as text, and for the end mark of a table row that still has surviving
    /// content, which keeps the next row from running into it.
    pub(super) fn keeps(&self, character: char, fc: u32, deleted: bool) -> bool {
        let in_table = self.lists.table_for_paragraph_end(fc);
        if character == CELL_MARK && in_table.is_some_and(|table| table.row_end) {
            let keep = !deleted || self.row_has_content.get();
            self.row_has_content.set(false);
            return keep;
        }
        let keep = !deleted || matches!(character, FIELD_BEGIN | FIELD_SEPARATOR | FIELD_END);
        if !deleted && in_table.is_some() {
            self.row_has_content.set(true);
        }
        keep
    }
}
