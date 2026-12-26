//! What the readers of content streams share: the `q`/`Q` stack and the Forms being read. A reader
//! keeps its own parse mode, budgets and state type, and feeds each operator to [`ContentWalk::step`].

use crate::content::Operator;
use crate::object::ObjectRef;
use std::borrow::Borrow;

/// What a walk does at a `Q` that no `q` of its stream matches.
pub(crate) enum UnmatchedRestore {
    /// The state stays as it is.
    Ignore,
    /// The walk stops before the visitor sees the `Q`.
    Stop,
}

/// A reader of one content stream. `O` is how it takes each operator: owned, or borrowed from a
/// parsed stream that is read again later.
pub(crate) trait ContentVisitor<O = Operator> {
    /// The part of the graphics state that `q` saves and `Q` restores.
    type State: Clone;
    const UNMATCHED_RESTORE: UnmatchedRestore;

    /// Reads `operator`; a `q` or `Q` has already been applied to `state`. `depth` is the number of
    /// states saved. `false` stops the walk.
    fn operator(&mut self, state: &mut Self::State, depth: usize, operator: O) -> bool;
}

/// The graphics state of one content stream and the states its `q` operators saved.
pub(crate) struct ContentWalk<S> {
    pub(crate) state: S,
    saved: Vec<S>,
}

impl<S: Clone> ContentWalk<S> {
    pub(crate) fn new(state: S) -> Self {
        Self {
            state,
            saved: Vec::new(),
        }
    }

    /// Applies `operator` to the state stack and passes it to `visitor`. `false` when the walk stops.
    pub(crate) fn step<O, V>(&mut self, visitor: &mut V, operator: O) -> bool
    where
        O: Borrow<Operator>,
        V: ContentVisitor<O, State = S>,
    {
        match operator.borrow() {
            Operator::SaveState => self.saved.push(self.state.clone()),
            Operator::RestoreState => match self.saved.pop() {
                Some(saved) => self.state = saved,
                None if matches!(V::UNMATCHED_RESTORE, UnmatchedRestore::Stop) => return false,
                None => {}
            },
            _ => {}
        }
        visitor.operator(&mut self.state, self.saved.len(), operator)
    }

    /// Whether every `q` read so far has its `Q`.
    pub(crate) fn balanced(&self) -> bool {
        self.saved.is_empty()
    }
}

/// Whether a walk may read a Form it is about to paint.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FormEntry {
    Enter,
    /// The Form is already being read further out.
    Open,
    /// As many Forms are being read as the document's limits allow.
    TooDeep,
}

/// The Forms being read, outermost first.
#[derive(Default)]
pub(crate) struct OpenForms(Vec<ObjectRef>);

impl OpenForms {
    pub(crate) fn entry(&self, form: ObjectRef, max_depth: u32) -> FormEntry {
        if self.0.contains(&form) {
            FormEntry::Open
        } else if self.0.len() >= max_depth as usize {
            FormEntry::TooDeep
        } else {
            FormEntry::Enter
        }
    }

    pub(crate) fn push(&mut self, form: ObjectRef) {
        self.0.push(form);
    }

    pub(crate) fn pop(&mut self) {
        self.0.pop();
    }

    /// Whether the walk is in the page content, outside every Form.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
#[path = "walk_tests.rs"]
mod tests;
