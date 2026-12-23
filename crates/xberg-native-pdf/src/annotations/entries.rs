//! Annotation dictionary entries given as indirect references.

use crate::document::PdfDocument;
use crate::object::Object;
use std::borrow::Cow;
use std::collections::HashMap;

impl PdfDocument {
    /// The annotation dictionary with the entries read by value resolved: each may be an
    /// indirect reference, and so may the elements of an array (ISO 32000-1 §7.3.10). ~keep
    pub(super) fn resolve_annotation_entries<'a>(
        &self,
        dict: &'a HashMap<String, Object>,
    ) -> Cow<'a, HashMap<String, Object>> {
        const BY_VALUE: [&str; 12] = [
            "Contents",
            "Rect",
            "F",
            "C",
            "CA",
            "QuadPoints",
            "T",
            "M",
            "CreationDate",
            "Subj",
            "IC",
            "Border",
        ];
        let mut resolved = Cow::Borrowed(dict);
        for key in BY_VALUE {
            let value = match dict.get(key) {
                Some(Object::Reference(reference)) => self.load_object(*reference).unwrap_or(Object::Null),
                Some(value @ Object::Array(items)) if items.iter().any(|item| item.as_reference().is_some()) => {
                    value.clone()
                }
                _ => continue,
            };
            let value = match value {
                Object::Array(items) => Object::Array(
                    items
                        .into_iter()
                        .map(|item| match item {
                            Object::Reference(reference) => self.load_object(reference).unwrap_or(Object::Null),
                            item => item,
                        })
                        .collect(),
                ),
                value => value,
            };
            resolved.to_mut().insert(key.to_string(), value);
        }
        resolved
    }
}
