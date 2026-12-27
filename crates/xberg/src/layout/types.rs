use serde::{Deserialize, Serialize};
use std::fmt;

/// Bounding box in original image coordinates (x1, y1) top-left, (x2, y2) bottom-right.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BBox {
    /// Left edge (x-coordinate of the top-left corner).
    pub x1: f32,
    /// Top edge (y-coordinate of the top-left corner).
    pub y1: f32,
    /// Right edge (x-coordinate of the bottom-right corner).
    pub x2: f32,
    /// Bottom edge (y-coordinate of the bottom-right corner).
    pub y2: f32,
}

#[allow(dead_code)]
impl BBox {
    pub(crate) fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self { x1, y1, x2, y2 }
    }

    pub(crate) fn width(&self) -> f32 {
        (self.x2 - self.x1).max(0.0)
    }

    pub(crate) fn height(&self) -> f32 {
        (self.y2 - self.y1).max(0.0)
    }

    pub(crate) fn area(&self) -> f32 {
        self.width() * self.height()
    }

    /// Area of intersection with another bounding box.
    pub(crate) fn intersection_area(&self, other: &BBox) -> f32 {
        let x1 = self.x1.max(other.x1);
        let y1 = self.y1.max(other.y1);
        let x2 = self.x2.min(other.x2);
        let y2 = self.y2.min(other.y2);
        (x2 - x1).max(0.0) * (y2 - y1).max(0.0)
    }

    /// Intersection over Union with another bounding box.
    pub(crate) fn iou(&self, other: &BBox) -> f32 {
        iou_from_areas(self.intersection_area(other), self.area(), other.area())
    }

    /// Fraction of `other` that is contained within `self`.
    /// Returns 0.0..=1.0 where 1.0 means `other` is fully inside `self`.
    pub(crate) fn containment_of(&self, other: &BBox) -> f32 {
        let other_area = other.area();
        if other_area <= 0.0 {
            return 0.0;
        }
        self.intersection_area(other) / other_area
    }

    /// Fraction of page area this bbox covers.
    pub(crate) fn page_coverage(&self, page_width: f32, page_height: f32) -> f32 {
        let page_area = page_width * page_height;
        if page_area <= 0.0 {
            return 0.0;
        }
        self.area() / page_area
    }
}

/// Intersection over union of two rectangles, from their areas. 0.0 when the union is empty.
pub(crate) fn iou_from_areas<T>(intersection: T, first_area: T, second_area: T) -> T
where
    T: Copy + Default + PartialOrd + std::ops::Add<Output = T> + std::ops::Sub<Output = T> + std::ops::Div<Output = T>,
{
    let union = first_area + second_area - intersection;
    if union <= T::default() {
        T::default()
    } else {
        intersection / union
    }
}

impl fmt::Display for BBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{:.1}, {:.1}, {:.1}, {:.1}]", self.x1, self.y1, self.x2, self.y2)
    }
}

/// The 18 canonical document layout classes.
///
/// All model backends (RT-DETR, YOLO, etc.) map their native class IDs
/// to this shared set. Models with fewer classes (DocLayNet: 11, PubLayNet: 5)
/// map to the closest equivalent.
///
/// Wire format is snake_case in all serializers (JSON, TOML, YAML).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LayoutClass {
    /// Figure or table caption text.
    #[default]
    Caption,
    /// Chart or graph visualization.
    Chart,
    /// Footnote or endnote text.
    Footnote,
    /// Mathematical formula or equation.
    Formula,
    /// A single item in a bulleted or numbered list.
    ListItem,
    /// Running footer at the bottom of a page.
    PageFooter,
    /// Running header at the top of a page.
    PageHeader,
    /// Image, chart, or other graphical element.
    Picture,
    /// Section heading.
    SectionHeader,
    /// Data table.
    Table,
    /// Body text paragraph.
    Text,
    /// Document or chapter title.
    Title,
    /// Table of contents or index.
    DocumentIndex,
    /// Source code block.
    Code,
    /// Checkbox in selected state.
    CheckboxSelected,
    /// Checkbox in unselected state.
    CheckboxUnselected,
    /// Form field or form element.
    Form,
    /// Key-value pair region (e.g. label + value in a form).
    KeyValueRegion,
}

#[allow(dead_code)]
impl LayoutClass {
    /// Map from Docling RT-DETR model label ID (0-16) to LayoutClass.
    pub(crate) fn from_docling_id(id: i64) -> Option<Self> {
        match id {
            0 => Some(Self::Caption),
            1 => Some(Self::Footnote),
            2 => Some(Self::Formula),
            3 => Some(Self::ListItem),
            4 => Some(Self::PageFooter),
            5 => Some(Self::PageHeader),
            6 => Some(Self::Picture),
            7 => Some(Self::SectionHeader),
            8 => Some(Self::Table),
            9 => Some(Self::Text),
            10 => Some(Self::Title),
            11 => Some(Self::DocumentIndex),
            12 => Some(Self::Code),
            13 => Some(Self::CheckboxSelected),
            14 => Some(Self::CheckboxUnselected),
            15 => Some(Self::Form),
            16 => Some(Self::KeyValueRegion),
            _ => None,
        }
    }

    /// Map from DocLayNet class ID (0-10) to LayoutClass.
    ///
    /// DocLayNet classes: Caption, Footnote, Formula, List-item, Page-footer,
    /// Page-header, Picture, Section-header, Table, Text, Title.
    pub(crate) fn from_doclaynet_id(id: i64) -> Option<Self> {
        match id {
            0 => Some(Self::Caption),
            1 => Some(Self::Footnote),
            2 => Some(Self::Formula),
            3 => Some(Self::ListItem),
            4 => Some(Self::PageFooter),
            5 => Some(Self::PageHeader),
            6 => Some(Self::Picture),
            7 => Some(Self::SectionHeader),
            8 => Some(Self::Table),
            9 => Some(Self::Text),
            10 => Some(Self::Title),
            _ => None,
        }
    }

    /// Map from DocStructBench class ID (0-9) to LayoutClass.
    ///
    /// DocStructBench classes: Title, Plain Text, Abandoned Text, Figure,
    /// Figure Caption, Table, Table Caption, Table Footnote, Isolated Formula, Formula Caption.
    pub(crate) fn from_docstructbench_id(id: i64) -> Option<Self> {
        match id {
            0 => Some(Self::Title),
            1 => Some(Self::Text),
            2 => Some(Self::Text),
            3 => Some(Self::Picture),
            4 => Some(Self::Caption),
            5 => Some(Self::Table),
            6 => Some(Self::Caption),
            7 => Some(Self::Footnote),
            8 => Some(Self::Formula),
            9 => Some(Self::Caption),
            _ => None,
        }
    }

    /// Snake_case wire-format name (matches serde output).
    ///
    /// Equivalent to `format!("{self}")` but returns a `&'static str` slice
    /// for callers that need to avoid allocations.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Caption => "caption",
            Self::Chart => "chart",
            Self::Footnote => "footnote",
            Self::Formula => "formula",
            Self::ListItem => "list_item",
            Self::PageFooter => "page_footer",
            Self::PageHeader => "page_header",
            Self::Picture => "picture",
            Self::SectionHeader => "section_header",
            Self::Table => "table",
            Self::Text => "text",
            Self::Title => "title",
            Self::DocumentIndex => "document_index",
            Self::Code => "code",
            Self::CheckboxSelected => "checkbox_selected",
            Self::CheckboxUnselected => "checkbox_unselected",
            Self::Form => "form",
            Self::KeyValueRegion => "key_value_region",
        }
    }
}

impl fmt::Display for LayoutClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl BBox {
    /// Clamp this box to an image of `width` x `height` pixels, returning the
    /// integer crop rectangle `(x, y, w, h)`. `None` when the clamped region
    /// is empty.
    ///
    /// The gate is the union of the callers' gates: `encode_layout_region`
    /// (`layout-detection` + an OCR backend), the image/PDF formula crop
    /// paths (`formula-recognition`; the PDF one needs `pdf`) and the VLM
    /// region crop (`liter-llm` + `layout-detection` + `pdf`). This module
    /// also compiles under `layout-detection-tract`, which has no caller.
    #[cfg(any(
        all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")),
        all(feature = "formula-recognition", feature = "pdf"),
        all(feature = "liter-llm", feature = "layout-detection", feature = "pdf")
    ))]
    pub(crate) fn clamp_to_image(&self, width: u32, height: u32) -> Option<(u32, u32, u32, u32)> {
        let x1 = (self.x1.max(0.0) as u32).min(width.saturating_sub(1));
        let y1 = (self.y1.max(0.0) as u32).min(height.saturating_sub(1));
        let x2 = (self.x2.max(0.0).ceil() as u32).min(width);
        let y2 = (self.y2.max(0.0).ceil() as u32).min(height);
        let w = x2.saturating_sub(x1);
        let h = y2.saturating_sub(y1);
        if w == 0 || h == 0 { None } else { Some((x1, y1, w, h)) }
    }
}

/// A point in image pixel coordinates (origin at the top-left, y down).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point2D {
    /// Horizontal coordinate in pixels.
    pub x: f32,
    /// Vertical coordinate in pixels.
    pub y: f32,
}

/// Page-level geometric deformation predicted by a layout model.
///
/// PP-DocLayout-V4 predicts a rectifying transform decomposed into a roll angle,
/// a quadrant confidence, a shear angle and horizontal/vertical perspective
/// (keystone) coefficients. The four geometric values describe the square
/// network input (`keep_ratio = false`); with `rectify_pages` enabled the layout
/// pipeline turns them into a page homography and rectifies image-route region
/// crops before OCR.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PageDeformation {
    /// Roll angle in degrees, in `[-180, 180]`; a multiple of 90 is a quarter turn.
    pub roll_degrees: f32,
    /// Confidence in the predicted roll quadrant.
    pub quadrant_confidence: f32,
    /// Shear angle in degrees.
    pub shear_degrees: f32,
    /// Horizontal keystone coefficient.
    pub keystone_x: f32,
    /// Vertical keystone coefficient.
    pub keystone_y: f32,
}

/// A single layout detection result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutDetection {
    /// Detected layout class (e.g. `Table`, `Text`, `Title`).
    pub class_name: LayoutClass,
    /// Detection confidence score in `[0.0, 1.0]`.
    pub confidence: f32,
    /// Axis-aligned bounding box in image pixel coordinates.
    pub bbox: BBox,
    /// Predicted quadrilateral corners in image pixel coordinates, clockwise from
    /// the top-left corner, when the model regresses quads (PP-DocLayout-V4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quad: Option<Vec<Point2D>>,
}

impl LayoutDetection {
    /// Sort detections by confidence in descending order.
    #[allow(dead_code)]
    pub(crate) fn sort_by_confidence_desc(mut detections: Vec<LayoutDetection>) -> Vec<LayoutDetection> {
        detections.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
        detections
    }

    #[allow(dead_code)]
    pub(crate) fn new(class_name: LayoutClass, confidence: f32, bbox: BBox) -> Self {
        Self {
            class_name,
            confidence,
            bbox,
            quad: None,
        }
    }

    /// Attach a predicted quad to this detection.
    #[allow(dead_code)]
    pub(crate) fn with_quad(mut self, quad: Vec<Point2D>) -> Self {
        self.quad = Some(quad);
        self
    }
}

impl fmt::Display for LayoutDetection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:20} conf={:.3}  bbox={}",
            self.class_name.as_str(),
            self.confidence,
            self.bbox
        )
    }
}

/// Pre-computed table markdown for a table detection region.
///
/// Produced by the TATR-based table structure recognizer and surfaced as part of
/// layout-aware OCR results.  The struct lives here (under `layout-detection-types`, pure-Rust)
/// so that consumers who do not enable `layout-detection` (ORT) can still reference
/// the type in their own code.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RecognizedTable {
    /// Detection bbox that this table corresponds to (for matching).
    pub detection_bbox: BBox,
    /// Table cells as a 2D vector (rows × columns).
    pub cells: Vec<Vec<String>>,
    /// Rendered markdown table.
    pub markdown: String,
}

/// Page-level detection result containing all detections and page metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectionResult {
    /// Page width in pixels (as seen by the model).
    pub page_width: u32,
    /// Page height in pixels (as seen by the model).
    pub page_height: u32,
    /// All layout detections on this page after postprocessing.
    pub detections: Vec<LayoutDetection>,
    /// Page-level geometric deformation predicted by the model (PP-DocLayout-V4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deformation: Option<PageDeformation>,
}

impl DetectionResult {
    #[allow(dead_code)]
    pub(crate) fn new(page_width: u32, page_height: u32, detections: Vec<LayoutDetection>) -> Self {
        Self {
            page_width,
            page_height,
            detections,
            deformation: None,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn with_deformation(
        page_width: u32,
        page_height: u32,
        detections: Vec<LayoutDetection>,
        deformation: Option<PageDeformation>,
    ) -> Self {
        Self {
            page_width,
            page_height,
            detections,
            deformation,
        }
    }
}

#[cfg(all(
    test,
    any(
        all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")),
        all(feature = "formula-recognition", feature = "pdf"),
        all(feature = "liter-llm", feature = "layout-detection", feature = "pdf")
    )
))]
mod clamp_tests {
    use super::BBox;

    fn bbox(x1: f32, y1: f32, x2: f32, y2: f32) -> BBox {
        BBox { x1, y1, x2, y2 }
    }

    #[test]
    fn interior_box_rounds_to_pixels() {
        assert_eq!(
            bbox(10.2, 5.7, 20.1, 15.3).clamp_to_image(100, 50),
            Some((10, 5, 11, 11))
        );
    }

    #[test]
    fn negative_and_oversized_coordinates_clamp() {
        assert_eq!(
            bbox(-8.0, -3.0, 400.0, 400.0).clamp_to_image(100, 50),
            Some((0, 0, 100, 50))
        );
    }

    #[test]
    fn empty_regions_yield_none() {
        assert_eq!(bbox(30.0, 20.0, 30.0, 40.0).clamp_to_image(100, 50), None);
        assert_eq!(bbox(10.0, 40.0, 90.0, 40.0).clamp_to_image(100, 50), None);
    }

    #[test]
    fn layout_geometry_and_deformation_roundtrip_and_omit_absent_fields() {
        use super::{DetectionResult, LayoutClass, LayoutDetection, PageDeformation, Point2D};

        let plain = LayoutDetection::new(LayoutClass::Text, 0.8, super::BBox::new(1.0, 2.0, 3.0, 4.0));
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("quad"), "{json}");
        let result = DetectionResult::new(10, 20, vec![plain]);
        let json = serde_json::to_string(&result).unwrap();
        assert!(!json.contains("deformation"), "{json}");

        let quad = vec![
            Point2D { x: 1.0, y: 2.0 },
            Point2D { x: 3.0, y: 2.0 },
            Point2D { x: 3.0, y: 4.0 },
            Point2D { x: 1.0, y: 4.0 },
        ];
        let deformation = PageDeformation {
            roll_degrees: 4.5,
            quadrant_confidence: 0.91,
            shear_degrees: 1.2,
            keystone_x: 0.01,
            keystone_y: -0.02,
        };
        let with_geometry =
            LayoutDetection::new(LayoutClass::Table, 0.9, super::BBox::new(1.0, 2.0, 3.0, 4.0)).with_quad(quad.clone());
        let result = DetectionResult::with_deformation(10, 20, vec![with_geometry], Some(deformation));
        let json = serde_json::to_string(&result).unwrap();
        let back: DetectionResult = serde_json::from_str(&json).unwrap();
        assert_eq!(back.detections[0].quad.as_ref().unwrap(), &quad);
        assert_eq!(back.deformation, Some(deformation));
    }
}

#[cfg(test)]
mod iou_tests {
    use super::*;

    #[test]
    fn overlapping_boxes_share_a_seventh_of_their_union() {
        let first = BBox::new(0.0, 0.0, 2.0, 2.0);

        assert_eq!(first.iou(&BBox::new(1.0, 1.0, 3.0, 3.0)), 1.0 / 7.0);
        assert_eq!(first.iou(&first), 1.0);
        assert_eq!(first.iou(&BBox::new(5.0, 5.0, 6.0, 6.0)), 0.0);
    }

    #[test]
    fn an_empty_union_is_no_overlap() {
        assert_eq!(iou_from_areas(0.0_f64, 0.0, 0.0), 0.0);
        assert_eq!(iou_from_areas(1.0_f64, 2.0, 3.0), 0.25);
    }
}
