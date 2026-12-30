use crate::pdf::hierarchy::SegmentData;
use crate::pdf::rotation::{InitialSpan, isolated_initial_beside_oblique_text};

use super::{PdfParagraph, paragraph_text_raw};

/// The exact source label of a page with enough oblique text to prove its isolation.
pub(super) struct IsolatedLabel {
    text: String,
    geometry: [f32; 5],
}

impl IsolatedLabel {
    /// Capture just the label before paragraph assembly takes ownership of the source spans.
    pub(super) fn capture(segments: &[SegmentData]) -> Option<Self> {
        let (index, label) = segments
            .iter()
            .enumerate()
            .filter(|(_, segment)| !segment.text.trim().is_empty())
            .min_by(|(_, left), (_, right)| left.x.total_cmp(&right.x))?;
        if label.assigned_role.is_some()
            || label.vertical_writing
            || !matches!(label.text.trim().as_bytes(), [letter] if letter.is_ascii_uppercase())
            || !isolated_initial_beside_oblique_text(span(label), index, segments.iter().map(span))
        {
            return None;
        }
        Some(Self {
            text: label.text.clone(),
            geometry: geometry(label),
        })
    }

    /// Inferred headings need the same unchanged, uniquely owned source segment.
    pub(super) fn preserve_role(&self, paragraphs: &mut [PdfParagraph]) {
        let mut owners = paragraphs.iter_mut().filter(|paragraph| {
            paragraph.lines.iter().any(|line| {
                line.segments
                    .iter()
                    .any(|segment| segment.text == self.text && geometry(segment) == self.geometry)
            })
        });
        let Some(owner) = owners.next() else {
            return;
        };
        if owners.next().is_some() || owner.heading_level.is_none() || owner.layout_class.is_some() {
            return;
        }
        let [line] = owner.lines.as_slice() else {
            return;
        };
        let [segment] = line.segments.as_slice() else {
            return;
        };
        if segment.assigned_role.is_none() && paragraph_text_raw(owner).trim() == self.text.trim() {
            owner.heading_level = None;
        }
    }
}

fn geometry(segment: &SegmentData) -> [f32; 5] {
    [
        segment.x,
        segment.y,
        segment.width,
        segment.height,
        segment.rotation_degrees,
    ]
}

fn span(segment: &SegmentData) -> InitialSpan<'_> {
    InitialSpan {
        text: &segment.text,
        x: segment.x,
        y: segment.y,
        width: segment.width,
        height: segment.height,
        rotation_degrees: segment.rotation_degrees,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::structure::types::LayoutHintClass;

    #[test]
    fn isolated_label_demotes_only_its_unique_inferred_heading() {
        let mut heading = super::super::tests::outline_para("A");
        heading.heading_level = Some(2);
        let initial = &mut heading.lines[0].segments[0];
        initial.x = 176.0;
        initial.y = 212.0;
        initial.width = 16.0;
        initial.height = 24.0;
        let mut oblique = initial.clone();
        oblique.text = "north".into();
        oblique.x = 193.0;
        oblique.y = 179.0;
        oblique.rotation_degrees = 48.0;
        let source = [initial.clone(), oblique];
        let label = IsolatedLabel::capture(&source).expect("isolated source label");
        drop(source);

        let mut ambiguous = [heading.clone(), heading.clone()];
        label.preserve_role(&mut ambiguous);
        assert!(ambiguous.iter().all(|owner| owner.heading_level == Some(2)));

        let mut layout_heading = heading.clone();
        layout_heading.layout_class = Some(LayoutHintClass::SectionHeader);
        label.preserve_role(std::slice::from_mut(&mut layout_heading));
        assert_eq!(layout_heading.heading_level, Some(2));

        let mut explicit = heading.clone();
        explicit.lines[0].segments[0].assigned_role = Some(2);
        label.preserve_role(std::slice::from_mut(&mut explicit));
        assert_eq!(explicit.heading_level, Some(2));

        label.preserve_role(std::slice::from_mut(&mut heading));
        assert_eq!(heading.heading_level, None);
    }
}
