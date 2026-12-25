use crate::object::Object;
use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, OnceLock};

use super::Annotation;

/// The annotation dictionaries of one page, in `/Annots` order.
///
/// Built once per page and cached on the document so text extraction, rendering and
/// annotation reads walk the page's `/Annots` array once instead of once each. Each
/// entry keeps its original index in `/Annots` for the span sequence offsets, shares
/// the cached annotation object, and materializes its parsed [`Annotation`] and raw
/// dictionary once on demand.
pub(crate) struct PageAnnotationSummary {
    entries: Vec<CachedAnnotation>,
    referenced_budget: AtomicUsize,
}

pub(crate) struct CachedAnnotation {
    index: usize,
    object: Arc<Object>,
    raw_dict: OnceLock<Arc<HashMap<String, Object>>>,
    parsed: OnceLock<Annotation>,
}

impl PageAnnotationSummary {
    /// `referenced_budget` is what building the list left of the page's copy budget.
    pub(crate) fn new(entries: Vec<CachedAnnotation>, referenced_budget: AtomicUsize) -> Self {
        Self {
            entries,
            referenced_budget,
        }
    }

    /// What is left of the page's budget for copying values given by reference.
    pub(crate) fn referenced_budget(&self) -> &AtomicUsize {
        &self.referenced_budget
    }

    pub(crate) fn entries(&self) -> &[CachedAnnotation] {
        &self.entries
    }
}

impl CachedAnnotation {
    pub(crate) fn new(index: usize, object: Arc<Object>) -> Self {
        Self {
            index,
            object,
            raw_dict: OnceLock::new(),
            parsed: OnceLock::new(),
        }
    }

    /// Position in the page's `/Annots` array, including skipped entries.
    pub(crate) fn index(&self) -> usize {
        self.index
    }

    /// The lazily parsed public annotation, shared by every read of this page.
    pub(crate) fn parsed(&self) -> &OnceLock<Annotation> {
        &self.parsed
    }

    /// The annotation dictionary, shared with the document's object cache.
    pub(crate) fn dict(&self) -> &HashMap<String, Object> {
        self.object.as_dict().expect("cached annotation is a dictionary")
    }

    pub(crate) fn raw_dict(&self) -> Arc<HashMap<String, Object>> {
        Arc::clone(self.raw_dict.get_or_init(|| Arc::new(self.dict().clone())))
    }

    #[cfg(test)]
    pub(crate) fn shared_raw_dict(&self) -> Arc<HashMap<String, Object>> {
        self.raw_dict()
    }
}
