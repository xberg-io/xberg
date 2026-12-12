use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement, NATIVE_MATH_FORMULA_ATTRIBUTE};

/// Only a formula whose text still carries the native math rebuild's sentinels is marked.
#[test]
fn only_a_formula_the_native_math_rebuild_wrote_is_marked() {
    let rebuilt = format!("{DISPLAY_OPEN}x^{{2}}{DISPLAY_CLOSE}");
    let mut doc = InternalDocument::default();
    for (kind, text) in [
        (ElementKind::Formula, rebuilt.as_str()),
        (ElementKind::Formula, "x 2"),
        (ElementKind::Paragraph, rebuilt.as_str()),
    ] {
        doc.elements.push(InternalElement::text(kind, text, 0));
    }
    super::mark_native_math_formulas(&mut doc);
    let marked: Vec<bool> = doc
        .elements
        .iter()
        .map(|element| {
            element
                .attributes
                .as_ref()
                .is_some_and(|attributes| attributes.contains_key(NATIVE_MATH_FORMULA_ATTRIBUTE))
        })
        .collect();
    assert_eq!(marked, [true, false, false]);
}
