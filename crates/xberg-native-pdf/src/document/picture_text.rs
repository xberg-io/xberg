//! Paint order of a page's text against a picture that covers the page.
//!
//! The `impl` is the same inherent `impl PdfDocument`. ~keep

use super::*;
use crate::content::parser::parse_content_stream_for;
use crate::content::walk::{ContentVisitor, ContentWalk, FormEntry, OpenForms, UnmatchedRestore};
use crate::content::{Matrix, Operator, TextElement};

/// Glyph bytes a page shows, counted by [`PdfDocument::glyphs_over_covering_image`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlyphsOverPicture {
    /// Visible glyph bytes shown after the last image that covers the page.
    pub over: usize,
    /// Visible glyph bytes shown anywhere on the page.
    pub visible: usize,
    /// Glyph bytes shown anywhere on the page, invisible ones (render mode 3 or 7) included.
    pub shown: usize,
    /// Glyph bytes shown after the last image that covers the page, invisible ones included.
    pub shown_over: usize,
}

/// Most operators one page walk reads, its own and those of every form it paints. A form painted
/// n times by each of a chain of forms is walked n^depth times; the walk stops at this bound.
const MAX_WALK_OPERATORS: usize = 1_000_000;

/// The running counts of one page walk.
struct PictureTextWalk {
    page: (f32, f32, f32, f32),
    min_coverage: f32,
    shown: usize,
    shown_over: usize,
    visible: usize,
    over: usize,
    covered: bool,
    forms: OpenForms,
    budget: usize,
}

impl PdfDocument {
    /// The glyph bytes the page shows in `Tj`, `TJ`, `'` and `"`: those shown visibly after the
    /// last image that alone covers at least `min_coverage` of its media box, those shown visibly,
    /// and all of them. A glyph in render mode 3 (invisible) or 7 (clip only) is not visible. Form
    /// XObjects are followed with their `/Matrix` and resources. `None` when no single image covers
    /// the page, when the page's content cannot be read, or when the walk reads more than
    /// [`MAX_WALK_OPERATORS`] operators.
    pub fn glyphs_over_covering_image(&self, page_index: usize, min_coverage: f32) -> Option<GlyphsOverPicture> {
        let _warnings = self.warning_scope();
        let (x0, y0, x1, y1) = self.get_page_media_box(page_index).ok()?;
        let resources = self.get_page_resources_shared(page_index).ok()?;
        let content = self.get_page_content_shared(page_index).ok()?;
        let operators = parse_content_stream_for(&content, self.limits()).ok()?;
        let mut walk = PictureTextWalk {
            page: (x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)),
            min_coverage,
            shown: 0,
            shown_over: 0,
            visible: 0,
            over: 0,
            covered: false,
            forms: OpenForms::default(),
            budget: MAX_WALK_OPERATORS,
        };
        self.walk_picture_text(operators, &resources, Matrix::identity(), 0, &mut walk)?;
        walk.covered.then_some(GlyphsOverPicture {
            over: walk.over,
            visible: walk.visible,
            shown: walk.shown,
            shown_over: walk.shown_over,
        })
    }

    /// Walks one content stream, starting from the CTM and text render mode in effect where it is
    /// painted. A `Q` with no `q` of this stream leaves the state as it is. `None` when the walk
    /// runs out of its operator budget.
    fn walk_picture_text(
        &self,
        operators: Vec<Operator>,
        resources: &Object,
        ctm: Matrix,
        render: u8,
        walk: &mut PictureTextWalk,
    ) -> Option<()> {
        walk.budget = walk.budget.checked_sub(operators.len())?;
        let mut state = ContentWalk::new((ctm, render));
        let mut stream = PictureTextStream {
            document: self,
            resources,
            walk,
        };
        operators
            .into_iter()
            .all(|operator| state.step(&mut stream, operator))
            .then_some(())
    }

    /// Paints the XObject `name` of `resources`: an image may cover the page, a form is walked
    /// with its own matrix and resources (its parent's when it has none). `None` when the walk runs
    /// out of its operator budget.
    fn paint_picture_text_xobject(
        &self,
        name: &str,
        resources: &Object,
        ctm: Matrix,
        render: u8,
        walk: &mut PictureTextWalk,
    ) -> Option<()> {
        let entry = resources
            .as_dict()
            .and_then(|resources| resources.get("XObject"))
            .and_then(|xobjects| self.resolve_object(xobjects).ok())
            .and_then(|xobjects| xobjects.as_dict()?.get(name).cloned());
        let Some(entry) = entry else { return Some(()) };
        let Ok(xobject) = self.resolve_object(&entry) else {
            return Some(());
        };
        let Some(dict) = xobject.as_dict() else { return Some(()) };
        match dict.get("Subtype").and_then(Object::as_name) {
            Some("Image") => walk.paint_image(&ctm),
            Some("Form") => {
                let Some(form) = entry.as_reference() else {
                    return Some(());
                };
                if walk.forms.entry(form, self.limits().max_form_depth) != FormEntry::Enter {
                    return Some(());
                }
                let Ok(data) = self.decode_stream_with_encryption(&xobject, form) else {
                    return Some(());
                };
                let Ok(operators) = parse_content_stream_for(&data, self.limits()) else {
                    return Some(());
                };
                let form_resources = match dict.get("Resources") {
                    Some(own) => self.resolve_object(own).unwrap_or_else(|_| resources.clone()),
                    None => resources.clone(),
                };
                let matrix = dict
                    .get("Matrix")
                    .and_then(|matrix| self.parse_matrix_from_object(matrix))
                    .unwrap_or_else(Matrix::identity);
                walk.forms.push(form);
                let walked = self.walk_picture_text(operators, &form_resources, matrix.multiply(&ctm), render, walk);
                walk.forms.pop();
                walked?;
            }
            _ => {}
        }
        Some(())
    }
}

/// One content stream of a page walk. Its state is the CTM and the text render mode.
struct PictureTextStream<'a> {
    document: &'a PdfDocument,
    resources: &'a Object,
    walk: &'a mut PictureTextWalk,
}

impl ContentVisitor for PictureTextStream<'_> {
    type State = (Matrix, u8);
    const UNMATCHED_RESTORE: UnmatchedRestore = UnmatchedRestore::Ignore;

    fn operator(&mut self, (ctm, render): &mut Self::State, _depth: usize, operator: Operator) -> bool {
        let shown = match operator {
            Operator::Cm { a, b, c, d, e, f } => {
                *ctm = Matrix { a, b, c, d, e, f }.multiply(ctm);
                0
            }
            Operator::Tr { render: mode } => {
                *render = mode;
                0
            }
            Operator::Do { name } => {
                let painted = self
                    .document
                    .paint_picture_text_xobject(&name, self.resources, *ctm, *render, self.walk);
                if painted.is_none() {
                    return false;
                }
                0
            }
            Operator::InlineImage { .. } => {
                self.walk.paint_image(ctm);
                0
            }
            Operator::Tj { text } | Operator::Quote { text } | Operator::DoubleQuote { text, .. } => text.len(),
            Operator::TJ { array } => array
                .iter()
                .map(|element| match element {
                    TextElement::String(bytes) => bytes.len(),
                    TextElement::Offset(_) => 0,
                })
                .sum(),
            _ => 0,
        };
        self.walk.shown += shown;
        self.walk.shown_over += shown;
        if !matches!(*render, 3 | 7) {
            self.walk.visible += shown;
            self.walk.over += shown;
        }
        true
    }
}

impl PictureTextWalk {
    /// An image painted into the unit square under `ctm`: when it covers the page, the text
    /// shown so far is under it.
    fn paint_image(&mut self, ctm: &Matrix) {
        if self.covers_page(ctm) {
            (self.covered, self.over, self.shown_over) = (true, 0, 0);
        }
    }

    fn covers_page(&self, ctm: &Matrix) -> bool {
        let (left, bottom, right, top) = self.page;
        let corners = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)].map(|(x, y)| ctm.transform_point(x, y));
        let (mut min_x, mut max_x, mut min_y, mut max_y) =
            (f32::INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::NEG_INFINITY);
        for point in corners {
            (min_x, max_x) = (min_x.min(point.x), max_x.max(point.x));
            (min_y, max_y) = (min_y.min(point.y), max_y.max(point.y));
        }
        let width = (max_x.min(right) - min_x.max(left)).max(0.0);
        let height = (max_y.min(top) - min_y.max(bottom)).max(0.0);
        let page_area = (right - left) * (top - bottom);
        page_area > f32::EPSILON && width * height >= self.min_coverage * page_area
    }
}
