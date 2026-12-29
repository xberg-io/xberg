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
    /// text. The reference counts for nothing.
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

/// What a story (the body, a header, a footer or a note) or one of its text boxes refers to, in its
/// kept content and in its tracked deletions.
#[derive(Debug, Default)]
pub(in crate::extraction::docx) struct StoryReferences {
    live: References,
    deleted: References,
}

impl StoryReferences {
    fn at(&mut self, place: Place) -> Option<&mut References> {
        match place {
            Place::Kept => Some(&mut self.live),
            Place::Deleted => Some(&mut self.deleted),
            Place::LeftOut => None,
        }
    }

    pub(in crate::extraction::docx) fn add_note(&mut self, note_type: NoteType, id: &str, place: Place) {
        if let Some(references) = self.at(place) {
            references.notes.insert((note_type, id.to_string()));
        }
    }

    pub(in crate::extraction::docx) fn add_comment(&mut self, id: &str, place: Place) {
        if let Some(references) = self.at(place) {
            references.comments.insert(id.to_string());
        }
    }

    /// Add what a text box at `place` refers to. The deletions in it are deletions wherever it is.
    pub(super) fn add_text_box(&mut self, text_box: Self, place: Place) {
        if let Some(references) = self.at(place) {
            references.notes.extend(text_box.live.notes);
            references.comments.extend(text_box.live.comments);
        }
        self.deleted.notes.extend(text_box.deleted.notes);
        self.deleted.comments.extend(text_box.deleted.comments);
    }
}

/// The references of all stories. A note can refer to another one that is defined before or after
/// it, so [`Self::dropped`] decides only when every story has been read.
#[derive(Debug, Default)]
pub(super) struct DocumentReferences {
    /// How many kept stories refer to each note and comment.
    live_notes: AHashMap<NoteId, usize>,
    live_comments: AHashMap<String, usize>,
    deleted: References,
    /// What each note refers to, for when it is dropped.
    of_notes: AHashMap<NoteId, Vec<References>>,
}

/// The notes and comments that are not kept.
#[derive(Debug, Default)]
pub(super) struct DroppedReferences(References);

impl DocumentReferences {
    /// Add the body, a header or a footer.
    pub(super) fn add(&mut self, story: StoryReferences) {
        self.count(story);
    }

    pub(super) fn add_note(&mut self, note_type: NoteType, id: &str, story: StoryReferences) {
        let references = self.count(story);
        self.of_notes
            .entry((note_type, id.to_string()))
            .or_default()
            .push(references);
    }

    fn count(&mut self, story: StoryReferences) -> References {
        for note in &story.live.notes {
            *self.live_notes.entry(note.clone()).or_default() += 1;
        }
        for comment in &story.live.comments {
            *self.live_comments.entry(comment.clone()).or_default() += 1;
        }
        self.deleted.notes.extend(story.deleted.notes);
        self.deleted.comments.extend(story.deleted.comments);
        story.live
    }

    /// The notes and comments that only deleted content refers to. What a dropped note refers to
    /// is deleted with it.
    pub(super) fn dropped(mut self) -> DroppedReferences {
        let mut dropped = References::default();
        let mut open: Vec<NoteId> = std::mem::take(&mut self.deleted.notes)
            .into_iter()
            .filter(|note| !self.live_notes.contains_key(note))
            .collect();
        while let Some(note) = open.pop() {
            for references in self.of_notes.remove(&note).into_iter().flatten() {
                for other in references.notes {
                    if release(&mut self.live_notes, &other) {
                        open.push(other);
                    }
                }
                for comment in references.comments {
                    release(&mut self.live_comments, &comment);
                    self.deleted.comments.insert(comment);
                }
            }
            dropped.notes.insert(note);
        }
        dropped.comments = self.deleted.comments;
        dropped
            .comments
            .retain(|comment| !self.live_comments.contains_key(comment));
        DroppedReferences(dropped)
    }
}

/// Take one kept story away from what refers to `id`, and return whether it was the last one.
fn release<K: std::hash::Hash + Eq>(live: &mut AHashMap<K, usize>, id: &K) -> bool {
    let Some(stories) = live.get_mut(id) else {
        return false;
    };
    *stories -= 1;
    let last = *stories == 0;
    if last {
        live.remove(id);
    }
    last
}

impl DroppedReferences {
    pub(super) fn has_note(&self, note_type: NoteType, id: &str) -> bool {
        !self.0.notes.is_empty() && self.0.notes.contains(&(note_type, id.to_string()))
    }

    pub(super) fn has_comment(&self, id: &str) -> bool {
        self.0.comments.contains(id)
    }
}
