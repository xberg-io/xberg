//! Whether TeX set a page without a formula, read from the fonts the page's resources name.
//!
//! The spans of text drawn inside a Form XObject keep the form's font resource alias (`F18`) as
//! their font name, so a page made of forms (a `pdfpages` handout) shows no font family in its
//! spans. The `/BaseFont` names are read from the page's `/Font` resources and those of the forms
//! it draws instead.

use std::collections::HashSet;

use xberg_native_pdf::object::{Object, ObjectRef};

use super::glyphs::{is_any_math_font, is_tex_text_font};

/// Most XObjects read for one page, forms and images alike; a page naming more is not judged.
const MAX_XOBJECTS: usize = 256;

/// Whether TeX set page `page_index` without a formula: a TeX text font is among its fonts and no
/// math font is. TeX sets every letter variable of a formula in a math font, so text on such a page that
/// looks like an equation (`x = 512;` in a code listing, `n=32` on a slide the page embeds) is not
/// math (#3929). `false` when the page cannot be read.
pub(crate) fn tex_page_without_math(doc: &xberg_native_pdf::PdfDocument, page_index: usize) -> bool {
    let Ok(page) = doc.get_page(page_index) else {
        return false;
    };
    let mut fonts = Vec::new();
    let mut walk = ResourceWalk {
        doc,
        seen: HashSet::new(),
        xobjects: 0,
    };
    let complete = page
        .as_dict()
        .and_then(|page| page.get("Resources"))
        .is_none_or(|resources| walk.collect(resources, &mut fonts));
    complete && tex_fonts_without_math(fonts.iter().map(String::as_str))
}

/// Whether `fonts` hold a TeX text font and no math font.
fn tex_fonts_without_math<'a>(fonts: impl IntoIterator<Item = &'a str> + Clone) -> bool {
    fonts.clone().into_iter().any(is_tex_text_font) && !fonts.into_iter().any(is_any_math_font)
}

struct ResourceWalk<'d> {
    doc: &'d xberg_native_pdf::PdfDocument,
    seen: HashSet<ObjectRef>,
    xobjects: usize,
}

impl ResourceWalk<'_> {
    /// Push the `/BaseFont` of every font in `resources` and in the resources of the forms it
    /// names onto `fonts`; `false` when the walk stopped at `MAX_XOBJECTS`.
    fn collect(&mut self, resources: &Object, fonts: &mut Vec<String>) -> bool {
        let Some(resources) = self.resolve(resources) else {
            return true;
        };
        let Some(resources) = resources.as_dict() else {
            return true;
        };
        if let Some(font_dict) = resources.get("Font").and_then(|fonts| self.resolve(fonts))
            && let Some(font_dict) = font_dict.as_dict()
        {
            for font in font_dict.values() {
                // A writer may store `/BaseFont` as an indirect object too. ~keep
                if let Some(font) = self.resolve(font)
                    && let Some(base) = font
                        .as_dict()
                        .and_then(|font| font.get("BaseFont"))
                        .and_then(|base| self.resolve(base))
                    && let Some(base) = base.as_name()
                {
                    fonts.push(base.to_owned());
                }
            }
        }
        let Some(xobjects) = resources.get("XObject").and_then(|xobjects| self.resolve(xobjects)) else {
            return true;
        };
        let Some(xobjects) = xobjects.as_dict() else {
            return true;
        };
        for xobject in xobjects.values() {
            if let Some(reference) = xobject.as_reference()
                && !self.seen.insert(reference)
            {
                continue;
            }
            self.xobjects += 1;
            if self.xobjects > MAX_XOBJECTS {
                return false;
            }
            let Some(form) = self.resolve(xobject) else {
                continue;
            };
            let Some(form) = form.as_dict() else {
                continue;
            };
            if form.get("Subtype").and_then(Object::as_name) != Some("Form") {
                continue;
            }
            if let Some(form_resources) = form.get("Resources")
                && !self.collect(form_resources, fonts)
            {
                return false;
            }
        }
        true
    }

    fn resolve(&self, object: &Object) -> Option<Object> {
        match object.as_reference() {
            Some(reference) => self.doc.load_object(reference).ok(),
            None => Some(object.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tex_fonts_without_math;

    #[test]
    fn a_tex_text_font_without_a_math_font_marks_the_page() {
        assert!(tex_fonts_without_math(["NKMUHG+CMR10", "BAAAAA+DejaVuSans"]));
        assert!(tex_fonts_without_math(["LMRoman10-Regular"]));
    }

    #[test]
    fn a_math_font_or_no_tex_font_leaves_the_page_unmarked() {
        assert!(!tex_fonts_without_math(["NKMUHG+CMR10", "ABCDEF+CMMI10"]));
        assert!(!tex_fonts_without_math(["NKMUHG+CMR10", "ABCDEF+ZEURM10"]));
        assert!(!tex_fonts_without_math(["Helvetica", "ArialMT"]));
        assert!(!tex_fonts_without_math([]));
    }
}
