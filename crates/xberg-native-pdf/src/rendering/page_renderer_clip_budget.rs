//! The memory one page render may keep in the clip masks its open `q` levels saved.

use crate::error::{Error, Result};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use tiny_skia::Mask;

#[derive(Default)]
struct Retained {
    /// Saved levels holding each mask, by its address.
    levels: HashMap<usize, usize>,
    bytes: u64,
    /// `0` sets no bound.
    max: u64,
    /// The total that first passed `max`.
    exceeded: Option<u64>,
}

/// The budget the content streams of one page render share. A mask is charged once however many
/// levels share it.
#[derive(Clone, Default)]
pub(in crate::rendering) struct SavedClipBudget(Arc<Mutex<Retained>>);

impl SavedClipBudget {
    /// Bounds the saved masks to `max_bytes` together,
    /// [`ResourceLimits::max_saved_clip_bytes`](crate::ResourceLimits::max_saved_clip_bytes).
    pub(in crate::rendering) fn new(max_bytes: usize) -> Self {
        Self(Arc::new(Mutex::new(Retained {
            max: max_bytes as u64,
            ..Retained::default()
        })))
    }

    /// Fails once the budget was passed, so that an error a caller recovered from is not lost.
    pub(in crate::rendering) fn check(&self) -> Result<()> {
        let retained = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match retained.exceeded {
            Some(value) => Err(Error::LimitExceeded {
                limit: "saved_clip_bytes",
                value,
                max: retained.max,
                filter: None,
            }),
            None => Ok(()),
        }
    }

    fn charge(&self, mask: &Arc<Mask>) -> Charge {
        let key = Arc::as_ptr(mask) as usize;
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let retained = &mut *guard;
        let levels = retained.levels.entry(key).or_insert(0);
        *levels += 1;
        if *levels == 1 {
            retained.bytes = retained.bytes.saturating_add(mask.data().len() as u64);
            if retained.max > 0 && retained.bytes > retained.max {
                retained.exceeded.get_or_insert(retained.bytes);
            }
        }
        Charge {
            budget: self.clone(),
            mask: Arc::clone(mask),
        }
    }
}

/// One saved level's hold on its mask, released on drop.
struct Charge {
    budget: SavedClipBudget,
    /// Held so that no other mask takes its address while it is counted.
    mask: Arc<Mask>,
}

impl Drop for Charge {
    fn drop(&mut self) {
        let mut guard = self.budget.0.lock().unwrap_or_else(PoisonError::into_inner);
        let retained = &mut *guard;
        let key = Arc::as_ptr(&self.mask) as usize;
        let Some(levels) = retained.levels.get_mut(&key) else {
            return;
        };
        *levels -= 1;
        if *levels == 0 {
            retained.levels.remove(&key);
            retained.bytes = retained.bytes.saturating_sub(self.mask.data().len() as u64);
        }
    }
}

/// The charges of one content stream's open `q` levels. Dropping it releases the levels the stream
/// never restored.
#[derive(Default)]
pub(in crate::rendering) struct SavedClipLevels {
    budget: SavedClipBudget,
    charges: Vec<Option<Charge>>,
}

impl SavedClipLevels {
    pub(in crate::rendering) fn new(budget: SavedClipBudget) -> Self {
        Self {
            budget,
            charges: Vec::new(),
        }
    }

    /// Records the level a `q` saved. [`SavedClipBudget::check`] reports a budget this passed.
    pub(in crate::rendering) fn save(&mut self, clip: Option<&Arc<Mask>>) {
        let charge = clip.map(|mask| self.budget.charge(mask));
        self.charges.push(charge);
    }

    pub(in crate::rendering) fn restore(&mut self) {
        self.charges.pop();
    }
}
