//! Per-document cap on the pages automatic VLM escalation may send to a provider.

use std::collections::HashSet;

/// Backend name of the provider-backed VLM pipeline stage.
const VLM_BACKEND: &str = "vlm";

/// Pages admitted to VLM escalation for one document run.
///
/// A page takes a slot the first time it reaches the escalation stage and keeps it, so a page
/// re-entering the stage (a pipeline re-run) is never counted twice; provider retries happen
/// inside the stage and never reach this budget. Slots go to whichever pages reach the stage
/// first, so under concurrent page evaluation the admitted set depends on scheduling, while its
/// size never exceeds the limit.
#[derive(Debug)]
pub(crate) struct VlmEscalationBudget {
    limit: usize,
    admitted: parking_lot::Mutex<HashSet<usize>>,
}

impl VlmEscalationBudget {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            admitted: parking_lot::Mutex::new(HashSet::new()),
        }
    }

    /// Whether `page` may be escalated, taking a slot for it when one is free.
    pub(crate) fn try_admit(&self, page: usize) -> bool {
        let mut admitted = self.admitted.lock();
        if admitted.contains(&page) {
            return true;
        }
        if admitted.len() >= self.limit {
            return false;
        }
        admitted.insert(page);
        true
    }

    pub(super) fn limit(&self) -> usize {
        self.limit
    }

    #[cfg(test)]
    pub(crate) fn admitted_pages(&self) -> usize {
        self.admitted.lock().len()
    }
}

/// Whether the available stage at `stage_position` is the first stage the pipeline requested.
///
/// Availability filtering drops unregistered backends, so a later stage can sit at position 0 of
/// the available list; it is still an escalation, which the requested order decides.
pub(super) fn is_first_requested(stage_position: usize, backend: &str, first_requested: Option<&str>) -> bool {
    stage_position == 0 && first_requested == Some(backend)
}

/// Whether the pipeline stage may run for `page`.
///
/// Only a provider VLM stage that is not the first requested stage is an escalation; the first
/// requested stage, any other backend, and a run without a budget are never limited.
pub(super) fn stage_admitted(
    budget: Option<&VlmEscalationBudget>,
    first_requested: bool,
    backend: &str,
    page: usize,
) -> bool {
    match budget {
        Some(budget) if !first_requested && backend == VLM_BACKEND => budget.try_admit(page),
        _ => true,
    }
}
