//! Append a measured Polygon annotation to an existing PDF.
//!
//! This is the xberg-facing wrapper around the native writer. It takes the
//! public annotation shape, copies the measure dictionary verbatim, and returns
//! the complete PDF bytes as an incremental update: the original bytes and every
//! other object are preserved.

use crate::types::{AnnotationPoint, BoundingBox, MeasureData};
use crate::{Result, XbergError};
use serde::{Deserialize, Serialize};

/// A Polygon annotation to append to an existing PDF.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PolygonAnnotationInput {
    /// Vertices in PDF page points with y increasing upwards. At least three are
    /// required.
    pub vertices: Vec<AnnotationPoint>,
    /// Explicit rectangle; `None` computes the tight bounds of the vertices.
    pub rect: Option<BoundingBox>,
    /// Annotation text (PDF `/Contents`).
    pub contents: Option<String>,
    /// Annotation subject (PDF `/Subj`).
    pub subject: Option<String>,
    /// Measure dictionary copied onto the annotation (PDF `/Measure`).
    pub measure: Option<MeasureData>,
    /// Colour components (PDF `/C`): gray, RGB or CMYK values in `0.0..=1.0`.
    pub color: Option<Vec<f64>>,
}

/// A Polygon annotation and the zero-based page it is appended to.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PolygonAnnotationPlacement {
    /// Zero-based page index.
    pub page_index: usize,
    /// Annotation to append to that page.
    pub annotation: PolygonAnnotationInput,
}

/// Append `annotation` to `page_index` (zero-based) and return the complete PDF.
///
/// # Errors
///
/// Returns an error when the input is not a readable PDF, the page does not
/// exist, the document is encrypted (writing unencrypted bytes would not open in
/// the source context), or the geometry is not representable: fewer than three
/// vertices, a non-finite vertex or rect, or a colour component outside
/// `0.0..=1.0`.
pub fn append_polygon_annotation(
    pdf: &[u8],
    page_index: usize,
    annotation: &PolygonAnnotationInput,
) -> Result<Vec<u8>> {
    let document = open_for_annotation_write(pdf)?;
    let native = to_native_annotation(annotation);
    document
        .append_polygon_annotation(page_index, &native)
        .map_err(append_annotation_error)
}

/// Append several Polygon annotations in one incremental update and return the complete PDF.
///
/// Each placement names a zero-based page index and the annotation to add to that page. The
/// source bytes are copied once, each touched page dictionary is rewritten once, and one
/// xref section plus trailer covers every new object. Annotations for one page keep their
/// order in `/Annots`. An empty slice returns the source bytes unchanged.
///
/// # Errors
///
/// Returns the errors of [`append_polygon_annotation`] when any entry is invalid; nothing
/// is written unless every entry is valid.
pub fn append_polygon_annotations(pdf: &[u8], annotations: &[PolygonAnnotationPlacement]) -> Result<Vec<u8>> {
    let document = open_for_annotation_write(pdf)?;
    let native = annotations
        .iter()
        .map(|placement| (placement.page_index, to_native_annotation(&placement.annotation)))
        .collect::<Vec<_>>();
    let entries = native
        .iter()
        .map(|(page_index, annotation)| (*page_index, annotation))
        .collect::<Vec<_>>();

    document
        .append_polygon_annotations(&entries)
        .map_err(append_annotation_error)
}

fn open_for_annotation_write(pdf: &[u8]) -> Result<xberg_native_pdf::PdfDocument> {
    let limits = crate::pdf::native::limits::native_limits(None, None);
    xberg_native_pdf::PdfDocument::from_bytes_with_limits(pdf.to_vec(), limits)
        .map_err(|error| XbergError::Other(format!("could not open the PDF for annotation writing: {error}")))
}

fn append_annotation_error(error: xberg_native_pdf::Error) -> XbergError {
    XbergError::Other(format!("could not append the polygon annotation: {error}"))
}

fn to_native_annotation(annotation: &PolygonAnnotationInput) -> xberg_native_pdf::PolygonAnnotation {
    let mut native =
        xberg_native_pdf::PolygonAnnotation::new(annotation.vertices.iter().map(|point| [point.x, point.y]).collect());
    native.rect = annotation
        .rect
        .map(|bounds| [bounds.x0, bounds.y0, bounds.x1, bounds.y1]);
    native.contents = annotation.contents.clone();
    native.subject = annotation.subject.clone();
    native.color = annotation.color.clone();
    native.measure = annotation.measure.as_ref().map(to_native_measure);
    native
}

fn to_native_measure(measure: &MeasureData) -> xberg_native_pdf::MeasureDictionary {
    xberg_native_pdf::MeasureDictionary {
        subtype: measure.subtype.clone(),
        scale_ratio: measure.scale_ratio.clone(),
        x: measure.x.clone(),
        y: measure.y.clone(),
        distance: measure.distance.clone(),
        area: measure.area.clone(),
        angle: measure.angle.clone(),
        slope: measure.slope.clone(),
        origin: measure.origin.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal one-page PDF: catalog, pages node, page and empty content stream.
    fn skeleton_pdf() -> Vec<u8> {
        let objects = [
            (1u32, "<< /Type /Catalog /Pages 2 0 R >>"),
            (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
            (
                3,
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << >> /Contents 4 0 R >>",
            ),
            (4, "<< /Length 0 >>\nstream\n\nendstream"),
        ];
        let mut pdf = b"%PDF-1.6\n".to_vec();
        let mut offsets = Vec::new();
        for (id, body) in objects {
            offsets.push((id, pdf.len()));
            pdf.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
        }
        let xref_offset = pdf.len();
        let size = offsets.iter().map(|(id, _)| *id).max().unwrap_or(0) + 1;
        pdf.extend_from_slice(format!("xref\n0 {size}\n").as_bytes());
        pdf.extend_from_slice(b"0000000000 65535 f \n");
        for (_, offset) in &offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes(),
        );
        pdf
    }

    fn triangle() -> Vec<AnnotationPoint> {
        vec![
            AnnotationPoint { x: 0.0, y: 0.0 },
            AnnotationPoint { x: 10.0, y: 0.0 },
            AnnotationPoint { x: 10.0, y: 10.0 },
        ]
    }

    #[test]
    fn a_non_finite_vertex_is_rejected() {
        let pdf = skeleton_pdf();
        let mut annotation = PolygonAnnotationInput {
            vertices: triangle(),
            ..PolygonAnnotationInput::default()
        };
        annotation.vertices[1] = AnnotationPoint { x: f64::NAN, y: 0.0 };
        assert!(
            append_polygon_annotation(&pdf, 0, &annotation).is_err(),
            "a NaN vertex must not reach the PDF"
        );
    }

    #[test]
    fn a_non_finite_rect_is_rejected() {
        let pdf = skeleton_pdf();
        let annotation = PolygonAnnotationInput {
            vertices: triangle(),
            rect: Some(BoundingBox {
                x0: 0.0,
                y0: 0.0,
                x1: f64::INFINITY,
                y1: 10.0,
            }),
            ..PolygonAnnotationInput::default()
        };
        assert!(
            append_polygon_annotation(&pdf, 0, &annotation).is_err(),
            "an infinite rect must not reach the PDF"
        );
    }

    #[test]
    fn a_colour_outside_the_unit_range_is_rejected() {
        let pdf = skeleton_pdf();
        let annotation = PolygonAnnotationInput {
            vertices: triangle(),
            color: Some(vec![0.0, 1.5, 0.0]),
            ..PolygonAnnotationInput::default()
        };
        assert!(
            append_polygon_annotation(&pdf, 0, &annotation).is_err(),
            "a colour component above 1.0 must not reach the PDF"
        );
    }
    fn two_page_skeleton_pdf() -> Vec<u8> {
        let objects = [
            (1u32, "<< /Type /Catalog /Pages 2 0 R >>"),
            (2, "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>"),
            (
                3,
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << >> /Contents 5 0 R >>",
            ),
            (
                4,
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << >> /Contents 5 0 R >>",
            ),
            (5, "<< /Length 0 >>\nstream\n\nendstream"),
        ];
        let mut pdf = b"%PDF-1.6\n".to_vec();
        let mut offsets = Vec::new();
        for (id, body) in objects {
            offsets.push((id, pdf.len()));
            pdf.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
        }
        let xref_offset = pdf.len();
        let size = offsets.iter().map(|(id, _)| *id).max().unwrap_or(0) + 1;
        pdf.extend_from_slice(format!("xref\n0 {size}\n").as_bytes());
        pdf.extend_from_slice(b"0000000000 65535 f \n");
        for (_, offset) in &offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes(),
        );
        pdf
    }

    fn labelled_input(label: &str) -> PolygonAnnotationInput {
        PolygonAnnotationInput {
            vertices: triangle(),
            contents: Some(label.to_string()),
            ..PolygonAnnotationInput::default()
        }
    }

    fn contents_by_page(bytes: &[u8]) -> [Vec<String>; 2] {
        let document = xberg_native_pdf::PdfDocument::from_bytes(bytes.to_vec()).expect("the document opens");
        [0, 1].map(|page| {
            document
                .get_annotations(page)
                .expect("annotations are read")
                .into_iter()
                .filter_map(|annotation| annotation.contents)
                .collect()
        })
    }

    #[test]
    fn several_annotations_are_appended_in_one_incremental_section() {
        let source = two_page_skeleton_pdf();
        let placements = [
            PolygonAnnotationPlacement {
                page_index: 1,
                annotation: labelled_input("first"),
            },
            PolygonAnnotationPlacement {
                page_index: 0,
                annotation: labelled_input("second"),
            },
            PolygonAnnotationPlacement {
                page_index: 1,
                annotation: labelled_input("third"),
            },
        ];
        let written = append_polygon_annotations(&source, &placements).expect("the annotations are written");

        assert!(written.starts_with(&source));
        let sections = |bytes: &[u8]| bytes.windows(9).filter(|window| *window == b"startxref").count();
        assert_eq!(sections(&written), sections(&source) + 1);
        let appended = String::from_utf8_lossy(&written[source.len()..]).into_owned();
        assert_eq!(appended.matches(" obj\n").count(), 5, "three annotations and two pages");
        assert_eq!(contents_by_page(&written), [vec!["second"], vec!["first", "third"]]);
    }

    #[test]
    fn a_batch_with_an_invalid_entry_is_rejected() {
        let pdf = two_page_skeleton_pdf();
        let placements = [
            PolygonAnnotationPlacement {
                page_index: 0,
                annotation: labelled_input("valid"),
            },
            PolygonAnnotationPlacement {
                page_index: 2,
                annotation: labelled_input("out of range"),
            },
        ];
        let error = append_polygon_annotations(&pdf, &placements).expect_err("page 2 does not exist");
        assert!(
            error.to_string().contains("could not append the polygon annotation"),
            "{error}"
        );

        let mut invalid = labelled_input("non-finite");
        invalid.vertices[0].x = f64::NAN;
        let placements = [
            PolygonAnnotationPlacement {
                page_index: 0,
                annotation: labelled_input("valid"),
            },
            PolygonAnnotationPlacement {
                page_index: 1,
                annotation: invalid,
            },
        ];
        assert!(
            append_polygon_annotations(&pdf, &placements).is_err(),
            "a non-finite vertex must reject the whole batch"
        );
    }

    #[test]
    fn an_empty_batch_returns_the_source_unchanged() {
        let source = two_page_skeleton_pdf();
        assert_eq!(
            append_polygon_annotations(&source, &[]).expect("nothing to append"),
            source
        );
    }
}
