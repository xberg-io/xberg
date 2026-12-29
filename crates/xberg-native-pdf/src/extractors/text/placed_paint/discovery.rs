//! Bounded discovery of placed tags in Forms actually drawn on a page.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::TextExtractor;
use crate::cache::MutexExt;
use crate::content::Operator;
use crate::content::parser::visit_complete_content_stream_with_limit;
use crate::document::{PdfDocument, PlacedTagSearch};
use crate::error::{Error, Result};
use crate::limits::{MIN_FORM_CONTENT_CHARGE, ResourceLimits};
use crate::object::{Object, ObjectRef};

/// Keep the resource owner alive without cloning a potentially large dictionary.
#[derive(Clone)]
enum FormResources<'a> {
    Page(&'a Object),
    Form(ObjectRef, Arc<Object>),
}

impl FormResources<'_> {
    fn owner(&self) -> Option<ObjectRef> {
        match self {
            Self::Page(_) => None,
            Self::Form(owner, _) => Some(*owner),
        }
    }

    fn object(&self) -> Option<&Object> {
        match self {
            Self::Page(resources) => Some(resources),
            Self::Form(_, form) => form.as_dict()?.get("Resources"),
        }
    }

    fn drawn_forms(&self, doc: &PdfDocument, names: &[Arc<str>]) -> Result<Vec<ObjectRef>> {
        let Some(resources) = self.object() else {
            return Ok(Vec::new());
        };
        let resolve = |object: &Object| {
            let Some(reference) = object.as_reference() else {
                return Ok(None);
            };
            match doc.load_object_shared(reference) {
                Ok(shared) => Ok(Some(shared)),
                Err(Error::Cancelled) => Err(Error::Cancelled),
                Err(_) => Ok(None),
            }
        };
        let shared_resources = resolve(resources)?;
        let Some(xobjects) = shared_resources
            .as_deref()
            .unwrap_or(resources)
            .as_dict()
            .and_then(|dict| dict.get("XObject"))
        else {
            return Ok(Vec::new());
        };
        let shared_xobjects = resolve(xobjects)?;
        let Some(xobjects) = shared_xobjects.as_deref().unwrap_or(xobjects).as_dict() else {
            return Ok(Vec::new());
        };

        let mut drawn = Vec::new();
        let mut seen = HashSet::new();
        for (index, name) in names.iter().enumerate() {
            crate::limits::check_interrupt_at(doc.limits().interrupt(), index)?;
            if let Some(reference) = xobjects.get(name.as_ref()).and_then(Object::as_reference)
                && seen.insert(reference)
            {
                drawn.push(reference);
            }
        }
        // The pending stack pops from the end.
        drawn.reverse();
        Ok(drawn)
    }
}

impl TextExtractor<'_> {
    /// Search only Forms that the page or a reachable Form actually draws.
    pub(crate) fn forms_hold_the_tag(doc: &PdfDocument, content: &[u8], resources: &Object) -> Result<bool> {
        let limits = doc.limits();
        limits.check_interrupt()?;
        if limits.max_form_depth == 0 || !might_draw_form(content, limits)? {
            return Ok(false);
        }

        let (page, _) = scan(content, limits)?;
        if page.holds_tag {
            return Ok(true);
        }
        let scope = FormResources::Page(resources);
        let mut pending = Vec::new();
        pending.extend(
            scope
                .drawn_forms(doc, &page.drawn_names)?
                .into_iter()
                .map(|reference| (reference, scope.clone(), 1u32)),
        );

        let mut remaining = match limits.max_form_content_bytes {
            0 => usize::MAX,
            bytes => bytes,
        };
        // The same Form without Resources can describe a different subtree in
        // another scope, or can reach farther when visited at a shallower depth.
        let mut visits = HashMap::new();
        while let Some((reference, inherited, depth)) = pending.pop() {
            limits.check_interrupt()?;
            if remaining < MIN_FORM_CONTENT_CHARGE {
                break;
            }
            let form = match doc.load_object_shared(reference) {
                Ok(form) => form,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(_) => continue,
            };
            let Object::Stream { dict, .. } = form.as_ref() else {
                continue;
            };
            if dict.get("Subtype").and_then(Object::as_name) != Some("Form") {
                continue;
            }
            let scope = if dict.contains_key("Resources") {
                FormResources::Form(reference, Arc::clone(&form))
            } else {
                inherited
            };
            let visit = (reference, scope.owner());
            if visits.get(&visit).is_some_and(|&shallowest| shallowest <= depth) {
                continue;
            }
            visits.insert(visit, depth);

            let found = doc.placed_tag_forms.lock_or_recover().get(&reference).cloned();
            let found = match found {
                Some(found) => found,
                None => {
                    let cached = doc.xobject_stream_cache.lock_or_recover().get(&reference).cloned();
                    if cached.as_ref().is_some_and(|data| data.len() > remaining) {
                        continue;
                    }
                    match scan_form(doc, reference, &form, remaining, cached)? {
                        Some(found) => found,
                        None if limits.max_form_content_bytes == 0 => continue,
                        // A decoder may have spent its full allowance before it failed.
                        None => break,
                    }
                }
            };
            limits.check_interrupt()?;
            let cost = found.decoded_len.max(MIN_FORM_CONTENT_CHARGE);
            if cost > remaining {
                // This was a cached summary. No decode work was done on this visit.
                continue;
            }
            remaining -= cost;
            if found.holds_tag {
                return Ok(true);
            }
            if depth < limits.max_form_depth && !found.drawn_names.is_empty() {
                pending.extend(
                    scope
                        .drawn_forms(doc, &found.drawn_names)?
                        .into_iter()
                        .map(|child| (child, scope.clone(), depth + 1)),
                );
            }
        }
        limits.check_interrupt()?;
        Ok(false)
    }
}

fn might_draw_form(content: &[u8], limits: &ResourceLimits) -> Result<bool> {
    const CHUNK_BYTES: usize = 64 * 1024;
    let do_marker = memchr::memmem::Finder::new(b"Do");
    for start in (0..content.len()).step_by(CHUNK_BYTES) {
        limits.check_interrupt()?;
        let end = start.saturating_add(CHUNK_BYTES + 1).min(content.len());
        if do_marker.find(&content[start..end]).is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn scan_form(
    doc: &PdfDocument,
    reference: ObjectRef,
    form: &Object,
    remaining: usize,
    cached: Option<Arc<Vec<u8>>>,
) -> Result<Option<PlacedTagSearch>> {
    let limits = doc.limits();
    let data = match cached {
        Some(data) => data,
        None => match doc.decode_form_stream_with_limit(form, reference, remaining) {
            Ok(data) if data.len() <= remaining => doc.share_decoded_form_stream(reference, data),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            _ => return Ok(None),
        },
    };
    limits.check_interrupt()?;
    if data.len() > remaining {
        return Ok(None);
    }
    #[cfg(test)]
    doc.placed_tag_searches
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (found, complete) = scan(&data, limits)?;
    if complete || found.holds_tag {
        doc.placed_tag_forms.lock_or_recover().insert(reference, found.clone());
    }
    Ok(Some(found))
}

fn scan(data: &[u8], limits: &ResourceLimits) -> Result<(PlacedTagSearch, bool)> {
    let mut holds_tag = false;
    let mut names = Vec::new();
    let mut seen_names = HashSet::new();
    let complete = visit_complete_content_stream_with_limit(data, limits.operator_cap(), limits, |op| {
        match op {
            Operator::BeginMarkedContent { tag } | Operator::BeginMarkedContentDict { tag, .. }
                if tag == "PlacedPDF" =>
            {
                holds_tag = true;
                return false;
            }
            Operator::Do { name } => {
                let name: Arc<str> = name.into();
                if seen_names.insert(Arc::clone(&name)) {
                    names.push(name);
                }
            }
            _ => {}
        }
        true
    });
    limits.check_interrupt()?;
    let complete = match complete {
        Ok(complete) => complete,
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        // A capped scan can still follow proven Do operators in its prefix.
        // Never memoize this prefix as the complete contents of the Form.
        Err(_) => false,
    };
    Ok((
        PlacedTagSearch {
            holds_tag,
            drawn_names: names.into(),
            decoded_len: data.len(),
        },
        complete,
    ))
}
