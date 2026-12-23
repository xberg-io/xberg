//! Annotation dictionary entries given as indirect references (ISO 32000-1 §7.3.10).

use crate::document::PdfDocument;
use crate::object::Object;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Bytes of referenced values one page's annotations may copy. Many annotations can name one large
/// string or array, so without a bound a small file costs gigabytes. ~keep
pub(crate) const REFERENCED_VALUE_BUDGET: usize = 16 * 1024 * 1024;

/// Whether `bytes` of a value may be copied. Only what is reached through a reference is charged:
/// a direct value costs no more than the file holds it. ~keep
pub(super) fn may_copy(budget: &AtomicUsize, referenced: bool, bytes: usize) -> bool {
    !referenced || take_budget(budget, bytes)
}

fn take_budget(budget: &AtomicUsize, bytes: usize) -> bool {
    let Some(left) = budget.load(Ordering::Relaxed).checked_sub(bytes) else {
        tracing::warn!(bytes, "annotation entry given by reference skipped: copy budget spent");
        return false;
    };
    budget.store(left, Ordering::Relaxed);
    true
}

impl PdfDocument {
    /// The annotation dictionary with the entries read by value resolved: each may be an
    /// indirect reference, and so may the elements of a numeric array. Only scalars are ever
    /// copied out of a referenced object, and `budget` bounds what is copied in total. ~keep
    pub(super) fn resolve_annotation_entries<'a>(
        &self,
        dict: &'a HashMap<String, Object>,
        budget: &AtomicUsize,
    ) -> Cow<'a, HashMap<String, Object>> {
        const SCALARS: [&str; 7] = ["Contents", "F", "CA", "T", "M", "CreationDate", "Subj"];
        const NUMBER_ARRAYS: [&str; 5] = ["Rect", "C", "IC", "Border", "QuadPoints"];
        let mut resolved = Cow::Borrowed(dict);
        for key in SCALARS {
            let Some(Object::Reference(reference)) = dict.get(key) else {
                continue;
            };
            let value = match self.load_object_shared(*reference).ok().as_deref() {
                Some(value @ (Object::Integer(_) | Object::Real(_))) => value.clone(),
                Some(Object::String(bytes)) if take_budget(budget, bytes.len()) => Object::String(bytes.clone()),
                _ => Object::Null,
            };
            resolved.to_mut().insert(key.to_string(), value);
        }
        for key in NUMBER_ARRAYS {
            let Some(entry) = dict.get(key) else {
                continue;
            };
            let holds_reference = |items: &[Object]| items.iter().any(|item| item.as_reference().is_some());
            if entry.as_reference().is_none() && !entry.as_array().is_some_and(|items| holds_reference(items)) {
                continue;
            }
            let value = match self.resolve_borrowed(entry).ok().as_deref() {
                Some(Object::Array(items)) if take_budget(budget, items.len().saturating_mul(size_of::<Object>())) => {
                    let numbers: Vec<Object> = items.iter().map(|item| self.annotation_number(item)).collect();
                    // A rectangle with an unknown corner must not read as one with a zero there. ~keep
                    if key == "Rect" && numbers.iter().any(|number| matches!(number, Object::Null)) {
                        Object::Null
                    } else {
                        Object::Array(numbers)
                    }
                }
                _ => Object::Null,
            };
            resolved.to_mut().insert(key.to_string(), value);
        }
        resolved
    }

    /// `object` as a number, following a reference without copying anything else; `Null` otherwise.
    pub(crate) fn annotation_number(&self, object: &Object) -> Object {
        match self.resolve_borrowed(object).ok().as_deref() {
            Some(number @ (Object::Integer(_) | Object::Real(_))) => number.clone(),
            _ => Object::Null,
        }
    }

    /// Whether `/F`, direct or referenced, marks the annotation Invisible, Hidden or NoView.
    pub(crate) fn annotation_is_unviewable(&self, dict: &HashMap<String, Object>) -> bool {
        dict.get("F").is_some_and(
            |flags| matches!(self.annotation_number(flags), Object::Integer(f) if f & (0x1 | 0x2 | 0x20) != 0),
        )
    }

    /// The trimmed, non-empty `/Contents` of an annotation, direct or referenced. `referenced`
    /// says that `dict` was itself reached through a reference other annotations may share. ~keep
    pub(crate) fn annotation_contents(
        &self,
        dict: &HashMap<String, Object>,
        referenced: bool,
        budget: &AtomicUsize,
    ) -> Option<String> {
        let entry = dict.get("Contents")?;
        let resolved = self.resolve_borrowed(entry).ok()?;
        let bytes = resolved.as_string()?;
        if !may_copy(budget, referenced || entry.as_reference().is_some(), bytes.len()) {
            return None;
        }
        let decoded = crate::object::decode_pdf_text_string(bytes);
        let trimmed = decoded.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }
}
