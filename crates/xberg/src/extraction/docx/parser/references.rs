//! Which notes and comments of a document are still in use.
//!
//! One that only tracked-deleted content refers to goes with that content, instead of being written
//! as an unreferenced note or comment.

use ahash::{AHashMap, AHashSet};

use super::NoteType;

type NoteId = (NoteType, String);

#[derive(Debug, Default)]
struct References {
    notes: AHashSet<NoteId>,
    comments: AHashSet<String>,
}

/// Where a reference stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::extraction::docx) enum Place {
    Kept,
    /// In a tracked deletion. What it refers to goes with it if nothing kept refers to that.
    Deleted,
    /// In content that is left out for another reason, such as the old place of moved text or hidden
    /// text. The reference counts for nothing, unless a tracked deletion surrounds it.
    LeftOut,
}

impl Place {
    pub(in crate::extraction::docx) fn new(is_deleted: bool, is_kept: bool) -> Self {
        match (is_deleted, is_kept) {
            (true, _) => Self::Deleted,
            (false, true) => Self::Kept,
            (false, false) => Self::LeftOut,
        }
    }
}

impl References {
    fn extend(&mut self, other: Self) {
        self.notes.extend(other.notes);
        self.comments.extend(other.comments);
    }
}

/// What a story (the body, a header, a footer or a note) or one of its text boxes refers to, by the
/// place of the reference.
#[derive(Debug, Default)]
pub(in crate::extraction::docx) struct StoryReferences {
    live: References,
    deleted: References,
    left_out: References,
}

impl StoryReferences {
    fn at(&mut self, place: Place) -> &mut References {
        match place {
            Place::Kept => &mut self.live,
            Place::Deleted => &mut self.deleted,
            Place::LeftOut => &mut self.left_out,
        }
    }

    pub(in crate::extraction::docx) fn add_note(&mut self, note_type: NoteType, id: &str, place: Place) {
        self.at(place).notes.insert((note_type, id.to_string()));
    }

    pub(in crate::extraction::docx) fn add_comment(&mut self, id: &str, place: Place) {
        self.at(place).comments.insert(id.to_string());
    }

    /// Add what a text box at `place` refers to. A deletion around the text box also deletes what
    /// is hidden in it, and the deletions in it are deletions wherever it is.
    pub(super) fn add_text_box(&mut self, text_box: Self, place: Place) {
        self.at(place).extend(text_box.live);
        self.deleted.extend(text_box.deleted);
        self.at(match place {
            Place::Deleted => Place::Deleted,
            Place::Kept | Place::LeftOut => Place::LeftOut,
        })
        .extend(text_box.left_out);
    }
}

/// The references of all stories. A note can refer to another one that is defined before or after
/// it, so [`Self::dropped`] decides only when every story has been read.
#[derive(Debug, Default)]
pub(super) struct DocumentReferences {
    /// What the body, the headers and the footers refer to.
    live: References,
    /// What the tracked deletions of all stories, also of the notes, refer to.
    deleted: References,
    /// What the kept content of each note refers to.
    of_notes: AHashMap<NoteId, References>,
}

/// The notes and comments that are not kept.
#[derive(Debug, Default)]
pub(super) struct DroppedReferences(References);

impl DocumentReferences {
    /// Add the body, a header or a footer.
    pub(super) fn add(&mut self, story: StoryReferences) {
        self.live.extend(story.live);
        self.deleted.extend(story.deleted);
    }

    pub(super) fn add_note(&mut self, note_type: NoteType, id: &str, story: StoryReferences) {
        self.of_notes
            .entry((note_type, id.to_string()))
            .or_default()
            .extend(story.live);
        self.deleted.extend(story.deleted);
    }

    /// The notes and comments that only deleted content refers to, if need be through other notes.
    /// One that nothing refers to is kept, and so is what it refers to itself.
    pub(super) fn dropped(self) -> DroppedReferences {
        let deleted_notes = self.reached_from(self.deleted.notes.iter());
        let unreferenced = self.of_notes.keys().filter(|note| !deleted_notes.contains(note));
        let kept_notes = self.reached_from(self.live.notes.iter().chain(unreferenced));
        let dropped_notes: AHashSet<&NoteId> = deleted_notes.difference(&kept_notes).copied().collect();

        let comments_of = |notes: &AHashSet<&NoteId>| -> AHashSet<&String> {
            notes
                .iter()
                .filter_map(|note| self.of_notes.get(*note))
                .flat_map(|references| &references.comments)
                .collect()
        };
        let kept_comments = comments_of(&kept_notes);
        let dropped_comments = comments_of(&dropped_notes)
            .into_iter()
            .chain(&self.deleted.comments)
            .filter(|comment| !self.live.comments.contains(*comment) && !kept_comments.contains(comment));

        DroppedReferences(References {
            comments: dropped_comments.cloned().collect(),
            notes: dropped_notes.into_iter().cloned().collect(),
        })
    }

    /// The notes in `start` and every note that the kept content of one of them leads to.
    fn reached_from<'a>(&'a self, start: impl Iterator<Item = &'a NoteId>) -> AHashSet<&'a NoteId> {
        let mut reached = AHashSet::new();
        let mut open: Vec<&NoteId> = start.collect();
        while let Some(note) = open.pop() {
            if reached.insert(note)
                && let Some(references) = self.of_notes.get(note)
            {
                open.extend(&references.notes);
            }
        }
        reached
    }
}

impl DroppedReferences {
    pub(super) fn has_note(&self, note_type: NoteType, id: &str) -> bool {
        !self.0.notes.is_empty() && self.0.notes.contains(&(note_type, id.to_string()))
    }

    pub(super) fn has_comment(&self, id: &str) -> bool {
        self.0.comments.contains(id)
    }
}
