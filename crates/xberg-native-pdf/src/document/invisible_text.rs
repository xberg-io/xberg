//! The share of the text bytes of a page that render mode 3 (invisible) shows. A share of a half or more
//! marks the text layer of a scan. ~keep

use std::collections::HashMap;

use super::PdfDocument;
use crate::content::Operator;
use crate::content::operators::TextElement;
use crate::object::{Object, ObjectRef};

/// Operators read in the Forms that one page draws.
const MAX_FORM_OPERATORS: usize = 1_000_000;
/// Decoded Form bytes that one page reads.
const MAX_FORM_BYTES: usize = 64 * 1024 * 1024;
/// Deepest Form nesting that the count follows.
const MAX_FORM_DEPTH: usize = 16;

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
        self.shown_text(page, None).ratio()
    }

    /// The invisible share of every string that the page draws: also with `'` and `"`, and inside Form
    /// XObjects, each counted as often as the page draws it. Many scanners write their text layer into a Form.
    pub fn text_layer_invisible_ratio(&self, page: usize) -> f32 {
        let audit = FormAudit {
            operators: MAX_FORM_OPERATORS,
            bytes: MAX_FORM_BYTES,
            open: Vec::new(),
            counted: HashMap::new(),
        };
        self.shown_text(page, Some(audit)).ratio()
    }

    /// Without an `audit` the count reads `Tj` and `TJ` of the page content only.
    fn shown_text(&self, page: usize, mut audit: Option<FormAudit>) -> Shown {
        let _warnings = self.warning_scope();
        let Ok(data) = self.get_page_content_shared(page) else {
            return Shown::default();
        };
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
        mut render_mode: u8,
        mut audit: Option<&mut FormAudit>,
    ) -> Shown {
        let mut shown = Shown::default();
        let Ok(operators) = crate::content::parse_content_stream(content) else {
            return shown;
        };
        let mut saved: Vec<u8> = Vec::new();
        for operator in &operators {
            if let Some(audit) = audit.as_deref_mut()
                && !audit.open.is_empty()
            {
                let Some(left) = audit.operators.checked_sub(1) else {
                    break;
                };
                audit.operators = left;
            }
            match operator {
                Operator::SaveState => saved.push(render_mode),
                Operator::RestoreState => render_mode = saved.pop().unwrap_or(render_mode),
                Operator::Tr { render } => render_mode = *render,
                Operator::Tj { text } => shown.string(text.len(), render_mode),
                Operator::TJ { array } => {
                    let bytes = array
                        .iter()
                        .map(|element| match element {
                            TextElement::String(bytes) => bytes.len(),
                            TextElement::Offset(_) => 0,
                        })
                        .sum();
                    shown.string(bytes, render_mode);
                }
                Operator::Quote { text } | Operator::DoubleQuote { text, .. } if audit.is_some() => {
                    shown.string(text.len(), render_mode);
                }
                Operator::Do { name } => {
                    if let Some(audit) = audit.as_deref_mut() {
                        shown.add(self.shown_in_form(name, resources, render_mode, audit));
                    }
                }
                _ => {}
            }
        }
        shown
    }

    /// The text that the XObject `name` shows. An image, a Form that is already being read and a Form past
    /// the budget show none. A Form gets the render mode of its draw and gives none back.
    fn shown_in_form(&self, name: &str, resources: Option<&Object>, render_mode: u8, audit: &mut FormAudit) -> Shown {
        let reference = resources
            .and_then(Object::as_dict)
            .and_then(|resources| resources.get("XObject"))
            .and_then(|xobjects| self.deref_object(xobjects))
            .and_then(|xobjects| xobjects.as_dict()?.get(name)?.as_reference());
        let Some(reference) = reference else {
            return Shown::default();
        };
        if let Some(&shown) = audit.counted.get(&(reference, render_mode)) {
            return shown;
        }
        if audit.open.contains(&reference) || audit.open.len() >= MAX_FORM_DEPTH {
            return Shown::default();
        }
        let Ok(xobject) = self.load_object(reference) else {
            return Shown::default();
        };
        let Some(dict) = xobject.as_dict() else {
            return Shown::default();
        };
        if dict.get("Subtype").and_then(Object::as_name) != Some("Form") {
            return Shown::default();
        }
        let Ok(data) = self.decode_form_stream_with_limit(&xobject, reference, audit.bytes) else {
            return Shown::default();
        };
        let Some(left) = audit.bytes.checked_sub(data.len()) else {
            return Shown::default();
        };
        audit.bytes = left;
        let own = dict.get("Resources").and_then(|own| self.deref_object(own));
        audit.open.push(reference);
        let shown = self.shown_in_content(&data, own.as_deref().or(resources), render_mode, Some(audit));
        audit.open.pop();
        if own.is_some() {
            audit.counted.insert((reference, render_mode), shown);
        }
        shown
    }
}
