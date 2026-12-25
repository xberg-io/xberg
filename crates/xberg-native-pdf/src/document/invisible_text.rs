//! The share of the text bytes of a page that render mode 3 (invisible) shows. A share of a half or more
//! marks the text layer of a scan. ~keep

use std::collections::HashMap;

use super::PdfDocument;
use crate::content::Operator;
use crate::content::operators::TextElement;
use crate::content::parser::{parse_content_stream_for, visit_complete_content_stream_with_limit};
use crate::object::{Object, ObjectRef};

/// Operators read in the Forms that one page draws.
const MAX_FORM_OPERATORS: usize = 1_000_000;
/// Decoded Form bytes that one page reads.
const MAX_FORM_BYTES: usize = 64 * 1024 * 1024;

/// Shown text bytes, the invisible ones among them.
#[derive(Clone, Copy, Default)]
struct Shown {
    invisible: u64,
    all: u64,
}

impl Shown {
    fn add(&mut self, other: Shown) {
        self.invisible = self.invisible.saturating_add(other.invisible);
        self.all = self.all.saturating_add(other.all);
    }

    fn string(&mut self, bytes: usize, render_mode: u8) {
        let bytes = bytes as u64;
        self.add(Shown {
            invisible: if render_mode == 3 { bytes } else { 0 },
            all: bytes,
        });
    }

    fn ratio(self) -> f32 {
        if self.all == 0 {
            0.0
        } else {
            self.invisible as f32 / self.all as f32
        }
    }
}

/// The count of one content stream and the graphics state that it needs.
struct TextCount {
    shown: Shown,
    render_mode: u8,
    saved: Vec<u8>,
}

impl TextCount {
    fn read(&mut self, operator: &Operator) {
        match operator {
            Operator::SaveState => self.saved.push(self.render_mode),
            Operator::RestoreState => self.render_mode = self.saved.pop().unwrap_or(self.render_mode),
            Operator::Tr { render } => self.render_mode = *render,
            Operator::Tj { text } => self.shown.string(text.len(), self.render_mode),
            Operator::TJ { array } => {
                let bytes = array
                    .iter()
                    .map(|element| match element {
                        TextElement::String(bytes) => bytes.len(),
                        TextElement::Offset(_) => 0,
                    })
                    .sum();
                self.shown.string(bytes, self.render_mode);
            }
            _ => {}
        }
    }
}

/// The work that the Forms of one page may still take.
struct FormAudit {
    operators: usize,
    bytes: usize,
    /// The Forms being read, outermost first.
    open: Vec<ObjectRef>,
    /// Counts of Forms with their own `/Resources`, by the render mode they were drawn under.
    counted: HashMap<(ObjectRef, u8), Shown>,
}

impl PdfDocument {
    /// The invisible share of the strings that the page content stream shows with `Tj` and `TJ`, 0.0 for a
    /// page that shows none. Page classification and scan detection read this share.
    pub(super) fn compute_invisible_text_ratio(&self, page: usize) -> f32 {
        self.shown_text(page, None).map_or(0.0, Shown::ratio)
    }

    /// The invisible share of every string that the page draws: also with `'` and `"`, and inside Form
    /// XObjects, each counted as often as the page draws it. Many scanners write their text layer into a Form.
    ///
    /// The share is 0.0 when a part of the page cannot be read, because the strings that the count misses can
    /// be the visible ones.
    pub fn text_layer_invisible_ratio(&self, page: usize) -> f32 {
        let audit = FormAudit {
            operators: MAX_FORM_OPERATORS,
            bytes: MAX_FORM_BYTES,
            open: Vec::new(),
            counted: HashMap::new(),
        };
        self.shown_text(page, Some(audit)).map_or(0.0, Shown::ratio)
    }

    /// Without an `audit` the count reads `Tj` and `TJ` of the page content only. `None` is a page, or with an
    /// `audit` a part of it, that cannot be read.
    fn shown_text(&self, page: usize, mut audit: Option<FormAudit>) -> Option<Shown> {
        let _warnings = self.warning_scope();
        let data = self.get_page_content_shared(page).ok()?;
        // Only a count that follows Forms needs the page resources. ~keep
        let page = audit.as_ref().and_then(|_| self.get_page_shared(page).ok());
        let resources = page
            .as_ref()
            .and_then(|page| page.as_dict()?.get("Resources"))
            .and_then(|resources| self.deref_object(resources));
        self.shown_in_content(&data, resources.as_deref(), 0, audit.as_mut())
    }

    /// The text that `content` shows when it starts in `render_mode`, with `resources` in effect.
    fn shown_in_content(
        &self,
        content: &[u8],
        resources: Option<&Object>,
        render_mode: u8,
        audit: Option<&mut FormAudit>,
    ) -> Option<Shown> {
        let mut count = TextCount {
            shown: Shown::default(),
            render_mode,
            saved: Vec::new(),
        };
        let Some(audit) = audit else {
            for operator in &parse_content_stream_for(content, self.limits()).ok()? {
                count.read(operator);
            }
            return Some(count.shown);
        };
        // The count that follows Forms reads all of the content or gives no answer: it does not use the
        // recovery of the parser above. ~keep
        let limits = self.limits();
        let complete = visit_complete_content_stream_with_limit(content, usize::MAX, limits, |operator| {
            if !audit.open.is_empty() {
                let Some(left) = audit.operators.checked_sub(1) else {
                    return false;
                };
                audit.operators = left;
            }
            match &operator {
                Operator::Quote { text } | Operator::DoubleQuote { text, .. } => {
                    count.shown.string(text.len(), count.render_mode);
                }
                Operator::Do { name } => {
                    let Some(form) = self.shown_in_form(name, resources, count.render_mode, audit) else {
                        return false;
                    };
                    count.shown.add(form);
                }
                other => count.read(other),
            }
            true
        });
        matches!(complete, Ok(true)).then_some(count.shown)
    }

    /// The text that the XObject `name` shows, `None` if it cannot be read. An image and a Form that is
    /// already being read show none. A Form gets the render mode of its draw and gives none back.
    fn shown_in_form(
        &self,
        name: &str,
        resources: Option<&Object>,
        render_mode: u8,
        audit: &mut FormAudit,
    ) -> Option<Shown> {
        let reference = resources
            .and_then(Object::as_dict)
            .and_then(|resources| resources.get("XObject"))
            .and_then(|xobjects| self.deref_object(xobjects))
            .and_then(|xobjects| xobjects.as_dict()?.get(name)?.as_reference())?;
        if let Some(&shown) = audit.counted.get(&(reference, render_mode)) {
            return Some(shown);
        }
        if audit.open.contains(&reference) {
            return Some(Shown::default());
        }
        if audit.open.len() >= self.limits().max_form_depth as usize {
            return None;
        }
        let xobject = self.load_object(reference).ok()?;
        let dict = xobject.as_dict()?;
        if dict.get("Subtype").and_then(Object::as_name) != Some("Form") {
            return Some(Shown::default());
        }
        let data = self
            .decode_form_stream_with_limit(&xobject, reference, audit.bytes)
            .ok()?;
        audit.bytes = audit.bytes.checked_sub(data.len())?;
        let own = dict.get("Resources").and_then(|own| self.deref_object(own));
        audit.open.push(reference);
        let shown = self.shown_in_content(&data, own.as_deref().or(resources), render_mode, Some(audit));
        audit.open.pop();
        if let Some(shown) = shown.filter(|_| own.is_some()) {
            audit.counted.insert((reference, render_mode), shown);
        }
        shown
    }
}
