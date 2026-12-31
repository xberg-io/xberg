use super::ReadObservations;
use std::cell::RefCell;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Observation {
    Absent,
    ScaleOnly,
    Refused,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WordInventory {
    pub(crate) count: usize,
    pub(crate) skipped: usize,
}

#[derive(Debug)]
enum InventoryObservation {
    NotRequested,
    Absent,
    Recorded(WordInventory),
    Refused,
}

#[derive(Debug)]
struct ReadEvidence {
    geometry: Observation,
    inventory: InventoryObservation,
}

/// Where a read reports what it observed about its raster. The caller keeps one handle and puts
/// another on the config of the read it asks about.
#[derive(Debug, Clone)]
pub(crate) struct GeometryEvidence(Arc<parking_lot::Mutex<ReadEvidence>>);

thread_local! {
    // The preprocessing and iterator passes of one read run on its worker thread. ~keep
    static COLLECTOR: RefCell<Option<ReadObservations>> = const { RefCell::new(None) };
}

/// Runs a read on this thread and returns what its passes observed.
pub(crate) fn recording<T>(read: impl FnOnce() -> T) -> (T, ReadObservations) {
    struct Restore(Option<ReadObservations>);
    impl Drop for Restore {
        fn drop(&mut self) {
            COLLECTOR.set(self.0.take());
        }
    }

    let _restore = Restore(COLLECTOR.replace(Some(ReadObservations::default())));
    let result = read();
    let observations = COLLECTOR.take().unwrap_or_default();
    (result, observations)
}

/// Whether the in-progress read observed exactly one deskew pass that left the raster unrotated.
#[cfg(ocr_native)]
pub(crate) fn current_deskew_is_scale_only() -> bool {
    COLLECTOR.with_borrow(|collector| {
        collector
            .as_ref()
            .is_some_and(|observations| observations.deskews.as_slice() == [true])
    })
}

pub(crate) fn record_word_inventory(inventory: WordInventory) {
    COLLECTOR.with_borrow_mut(|collector| {
        if let Some(observations) = collector {
            observations.word_inventories.push((inventory.count, inventory.skipped));
        }
    });
}

pub(super) fn record(unrotated: bool) {
    COLLECTOR.with_borrow_mut(|collector| {
        if let Some(observations) = collector {
            observations.deskews.push(unrotated);
        }
    });
}

impl GeometryEvidence {
    /// Asks only whether the read left the raster's geometry at a scale of the source.
    pub(crate) fn of_geometry() -> Self {
        Self::new(InventoryObservation::NotRequested)
    }

    /// [`Self::of_geometry`], and the word count of the read's result iterator.
    pub(crate) fn with_word_inventory() -> Self {
        Self::new(InventoryObservation::Absent)
    }

    fn new(inventory: InventoryObservation) -> Self {
        Self(Arc::new(parking_lot::Mutex::new(ReadEvidence {
            geometry: Observation::Absent,
            inventory,
        })))
    }

    /// Adds what one read observed, or what its cached result recorded.
    // Only a single successful read without deskew rotation establishes scale-only geometry. ~keep
    pub(crate) fn absorb(&self, observations: &ReadObservations) {
        let mut state = self.0.lock();
        for &unrotated in &observations.deskews {
            state.geometry = if unrotated && state.geometry == Observation::Absent {
                Observation::ScaleOnly
            } else {
                Observation::Refused
            };
        }
        for &(count, skipped) in &observations.word_inventories {
            state.inventory = match state.inventory {
                InventoryObservation::Absent => InventoryObservation::Recorded(WordInventory { count, skipped }),
                InventoryObservation::NotRequested => InventoryObservation::NotRequested,
                InventoryObservation::Recorded(_) | InventoryObservation::Refused => InventoryObservation::Refused,
            };
        }
    }

    pub(crate) fn scale_only(&self) -> bool {
        self.0.lock().geometry == Observation::ScaleOnly
    }

    pub(crate) fn word_inventory(&self) -> Option<WordInventory> {
        match self.0.lock().inventory {
            InventoryObservation::Recorded(inventory) => Some(inventory),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_is_kept_only_for_one_authoritative_worker_read() {
        for reads in 0..=2 {
            let evidence = GeometryEvidence::with_word_inventory();
            let ((), observations) = recording(|| {
                record(true);
                for _ in 0..reads {
                    record_word_inventory(WordInventory { count: 513, skipped: 0 });
                }
            });
            evidence.absorb(&observations);
            assert!(evidence.scale_only());
            assert_eq!(
                evidence
                    .word_inventory()
                    .map(|inventory| (inventory.count, inventory.skipped)),
                (reads == 1).then_some((513, 0))
            );
        }
    }

    #[test]
    fn only_one_positive_deskew_observation_can_certify_the_selected_worker_read() {
        for (deskews, expected) in [
            (&[][..], false),
            (&[true][..], true),
            (&[false][..], false),
            (&[true, true][..], false),
            (&[false, true][..], false),
        ] {
            let evidence = GeometryEvidence::of_geometry();
            let ((), observations) = recording(|| deskews.iter().copied().for_each(record));
            evidence.absorb(&observations);
            assert_eq!(evidence.scale_only(), expected, "{deskews:?}");
        }
    }

    #[test]
    fn a_pass_outside_a_recording_is_not_kept_for_the_next_read() {
        record(true);
        let ((), observations) = recording(|| ());
        assert!(observations.deskews.is_empty());
    }
}
