use super::formula_regions_in_reading_order;
use crate::layout::{BBox, DetectionResult, LayoutClass, LayoutDetection};

fn det(class: LayoutClass, x1: f32, y1: f32) -> LayoutDetection {
    LayoutDetection {
        class_name: class,
        confidence: 0.9,
        bbox: BBox {
            x1,
            y1,
            x2: x1 + 10.0,
            y2: y1 + 10.0,
        },
        quad: None,
    }
}

#[test]
fn orders_formulas_top_to_bottom_then_left_to_right() {
    let page = DetectionResult {
        page_width: 100,
        page_height: 100,
        detections: vec![
            det(LayoutClass::Formula, 50.0, 40.0),
            det(LayoutClass::Text, 0.0, 0.0),
            det(LayoutClass::Formula, 10.0, 40.0),
            det(LayoutClass::Formula, 10.0, 5.0),
        ],
        deformation: None,
    };
    let ordered = formula_regions_in_reading_order(&page);
    let coords: Vec<(f32, f32)> = ordered.iter().map(|d| (d.bbox.y1, d.bbox.x1)).collect();
    assert_eq!(coords, vec![(5.0, 10.0), (40.0, 10.0), (40.0, 50.0)]);
}

#[test]
fn pages_without_formulas_yield_no_regions() {
    let page = DetectionResult {
        page_width: 100,
        page_height: 100,
        detections: vec![det(LayoutClass::Text, 0.0, 0.0), det(LayoutClass::Table, 5.0, 5.0)],
        deformation: None,
    };
    assert!(formula_regions_in_reading_order(&page).is_empty());
}

fn pt_box(x0: f64, y0: f64, x1: f64, y1: f64) -> crate::types::BoundingBox {
    crate::types::BoundingBox { x0, y0, x1, y1 }
}

#[test]
fn matching_counts_without_geometry_pair_positionally() {
    let assigned = super::assign_formula_slots(2, &[None, None], None);
    assert_eq!(assigned, vec![Some(0), Some(1)]);
}

#[test]
fn matching_counts_without_slot_bboxes_pair_positionally() {
    let regions = [pt_box(10.0, 100.0, 200.0, 130.0), pt_box(10.0, 10.0, 200.0, 40.0)];
    let assigned = super::assign_formula_slots(2, &[None, None], Some(&regions));
    assert_eq!(assigned, vec![Some(0), Some(1)]);
}

#[test]
fn mismatched_counts_pair_by_overlap_and_leave_the_rest_unassigned() {
    // Three regions, two slots; slots overlap regions 0 and 2.
    let regions = [
        pt_box(10.0, 100.0, 200.0, 130.0),
        pt_box(10.0, 50.0, 200.0, 80.0),
        pt_box(10.0, 10.0, 200.0, 40.0),
    ];
    let slots = [
        Some(pt_box(12.0, 12.0, 190.0, 38.0)),
        Some(pt_box(12.0, 102.0, 190.0, 128.0)),
    ];
    let assigned = super::assign_formula_slots(3, &slots, Some(&regions));
    assert_eq!(assigned, vec![Some(1), None, Some(0)]);
}

#[test]
fn matching_counts_pair_by_geometry_not_by_position() {
    // Two formulas on one line; the right one sits slightly higher, so it sorts first.
    let regions = [pt_box(180.5, 339.8, 190.0, 351.0), pt_box(119.5, 340.0, 150.0, 350.5)];
    let slots = [
        Some(pt_box(120.2, 340.2, 149.4, 350.2)),
        Some(pt_box(181.6, 340.2, 188.7, 350.2)),
    ];
    let assigned = super::assign_formula_slots(2, &slots, Some(&regions));
    assert_eq!(assigned, vec![Some(1), Some(0)]);
}

#[test]
fn matching_counts_pair_positionally_when_a_region_overlaps_nothing() {
    // Region 0 overlaps slot 1; region 1 overlaps neither a missing box nor a distant one.
    let regions = [pt_box(10.0, 100.0, 200.0, 130.0), pt_box(10.0, 10.0, 200.0, 40.0)];
    let near = Some(pt_box(12.0, 102.0, 190.0, 128.0));
    for slots in [[None, near], [Some(pt_box(300.0, 300.0, 400.0, 330.0)), near]] {
        let assigned = super::assign_formula_slots(2, &slots, Some(&regions));
        assert_eq!(assigned, vec![Some(0), Some(1)]);
    }
}

#[test]
fn best_overlap_pairs_first_regardless_of_region_order() {
    // Region 0 overlaps slot 0 by 0.8 and slot 1 by 0.6; region 1 covers slot 0 exactly.
    let regions = [pt_box(2.0, 0.0, 16.0, 10.0), pt_box(0.0, 0.0, 10.0, 10.0)];
    let slots = [Some(pt_box(0.0, 0.0, 10.0, 10.0)), Some(pt_box(10.0, 0.0, 20.0, 10.0))];
    let assigned = super::assign_formula_slots(2, &slots, Some(&regions));
    assert_eq!(assigned, vec![Some(1), Some(0)]);
}

#[test]
fn matching_counts_find_a_complete_geometric_assignment_before_falling_back() {
    let regions = [pt_box(10.0, 0.0, 25.0, 10.0), pt_box(5.0, 0.0, 15.0, 10.0)];
    let slots = [Some(pt_box(10.0, 0.0, 20.0, 10.0)), Some(pt_box(20.0, 0.0, 30.0, 10.0))];
    let assigned = super::assign_formula_slots(2, &slots, Some(&regions));
    assert_eq!(assigned, vec![Some(1), Some(0)]);
}

#[test]
fn matching_counts_complete_a_chain_of_contested_slots() {
    let regions = [
        pt_box(10.0, 0.0, 25.0, 10.0),
        pt_box(20.0, 0.0, 35.0, 10.0),
        pt_box(5.0, 0.0, 15.0, 10.0),
    ];
    let slots = [
        Some(pt_box(10.0, 0.0, 20.0, 10.0)),
        Some(pt_box(20.0, 0.0, 30.0, 10.0)),
        Some(pt_box(30.0, 0.0, 40.0, 10.0)),
    ];
    let assigned = super::assign_formula_slots(3, &slots, Some(&regions));
    assert_eq!(assigned, vec![Some(1), Some(2), Some(0)]);
}

#[test]
fn mismatched_counts_give_a_contested_slot_to_the_best_overlap() {
    // Region 0 overlaps the slot by 0.6 (IoU 0.43); region 1 contains it (IoU 0.25).
    let regions = [pt_box(4.0, 0.0, 14.0, 10.0), pt_box(0.0, 0.0, 40.0, 10.0)];
    let slots = [Some(pt_box(0.0, 0.0, 10.0, 10.0))];
    let assigned = super::assign_formula_slots(2, &slots, Some(&regions));
    assert_eq!(assigned, vec![None, Some(0)]);
}

#[test]
fn a_region_keeps_the_slot_it_overlaps_most() {
    let regions = [pt_box(0.0, 0.0, 10.0, 10.0)];
    let slots = [Some(pt_box(0.0, 0.0, 10.0, 10.0)), Some(pt_box(3.0, 0.0, 13.0, 10.0))];
    let assigned = super::assign_formula_slots(1, &slots, Some(&regions));
    assert_eq!(assigned, vec![Some(0)]);
}

#[test]
fn nested_boxes_tied_on_overlap_pair_by_iou() {
    // Each region contains or sits inside both slots, so every overlap is 1.0.
    let regions = [pt_box(0.0, 0.0, 100.0, 20.0), pt_box(10.0, 5.0, 20.0, 15.0)];
    let slots = [Some(pt_box(10.0, 5.0, 20.0, 15.0)), Some(pt_box(0.0, 0.0, 98.0, 20.0))];
    let assigned = super::assign_formula_slots(2, &slots, Some(&regions));
    assert_eq!(assigned, vec![Some(1), Some(0)]);
}

#[test]
fn mismatched_counts_without_geometry_assign_nothing() {
    let slots = [Some(pt_box(0.0, 0.0, 10.0, 10.0))];
    let assigned = super::assign_formula_slots(3, &slots, None);
    assert_eq!(assigned, vec![None, None, None]);
}

#[test]
fn slots_without_bboxes_stay_unassigned_on_mismatch() {
    let regions = [pt_box(0.0, 0.0, 100.0, 30.0)];
    let assigned = super::assign_formula_slots(1, &[None, None], Some(&regions));
    assert_eq!(assigned, vec![None]);
}

#[test]
fn synthesis_needs_geometry_when_the_page_carries_formula_text() {
    // No geometry, no text: a scanned page OCR'd to plain text synthesizes.
    assert!(super::formula_synthesis_allowed(false, 0, 0));
    // No geometry, text present: synthesis would duplicate it.
    assert!(!super::formula_synthesis_allowed(false, 1, 0));
    assert!(!super::formula_synthesis_allowed(false, 0, 2));
    // With geometry, unpaired regions synthesize regardless of text.
    assert!(super::formula_synthesis_allowed(true, 3, 1));
}

#[test]
fn overlap_ratio_is_intersection_over_smaller_area() {
    let big = pt_box(0.0, 0.0, 100.0, 100.0);
    let small = pt_box(50.0, 50.0, 150.0, 150.0);
    assert!((super::bbox_overlap_ratio(&big, &small) - 0.25).abs() < 1e-9);
    let contained = pt_box(10.0, 10.0, 20.0, 20.0);
    assert!((super::bbox_overlap_ratio(&big, &contained) - 1.0).abs() < 1e-9);
    assert_eq!(
        super::bbox_overlap_ratio(&big, &pt_box(200.0, 200.0, 300.0, 300.0)),
        0.0
    );
}

/// A recognized formula gets back, as a `\tag`, the equation number the text it replaces ends
/// with, unless it already carries that number. A different number of its own does not count.
#[test]
fn a_dropped_equation_number_comes_back_once() {
    let keep = |latex: &str, replaced: &str| super::keep_equation_number(latex.to_string(), replaced);
    assert_eq!(keep(r"\phi(x),", "\u{3c6}(x), (10)"), r"\phi(x), \tag{10}");
    assert_eq!(keep("a=b", "a = b (4.12)"), r"a=b \tag{4.12}");
    assert_eq!(keep("a=b", "a = b (2a)"), r"a=b \tag{2a}");
    assert_eq!(keep("a=b", "a = b (3)."), r"a=b \tag{3}");
    assert_eq!(keep("a=b,", "a = b, (3);"), r"a=b, \tag{3}");
    assert_eq!(keep(r"=f\left(1\right)", "= f(1) (3)"), r"=f\left(1\right) \tag{3}");
    assert_eq!(keep(r"a=b\quad(4)", "a = b (3)"), r"a=b\quad(4) \tag{3}");
    assert_eq!(keep(r"a=b\qquad(3\mathrm{a})", "a = b (3a)"), r"a=b\qquad(3\mathrm{a})");
    for numbered in [
        r"a=b \tag{3}",
        r"a=b \eqno(3)",
        r"a=b\quad(3)",
        r"a=b ( 3 )",
        r"a=b,\quad(3)\quad.",
        r"a=b\mathrm{~(3)}",
        r"a=b\text{(3)}",
        r"a=b_{(3)}",
        r"a=b\quad\left(3\right)",
        r"a=b\qquad\bigl(3\bigr)",
        r"a=b\quad\big(3\big)",
        r"a=b\quad(\mathbf{3})",
        r"a=b\quad(\boldsymbol{3})",
    ] {
        assert_eq!(keep(numbered, "a = b (3)"), numbered);
    }
    for (latex, replaced) in [
        ("a=b", "a = b"),
        ("a=b", "(3) a = b"),
        ("a=b", "a = b (3) 2"),
        ("a=b", "a = b (x+1)"),
        ("f^{(1)}=0", "f = 0 (1)"),
    ] {
        assert_eq!(keep(latex, replaced), latex);
    }
}

fn latex_without_number(_crop: &image::RgbImage) -> Option<String> {
    Some("a=b".to_string())
}

/// Clears the stub recognizer however the test ends.
struct StubRecognizer;

impl Drop for StubRecognizer {
    fn drop(&mut self) {
        *crate::formula_recognition::STUB_RECOGNIZER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

/// A LaTeX-OCR answer gets the number back too, in the element and in the side channel alike.
#[tokio::test]
#[serial_test::serial]
async fn a_latex_ocr_answer_keeps_the_equation_number_of_the_text_it_replaces() {
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    let _stub = StubRecognizer;
    *crate::formula_recognition::STUB_RECOGNIZER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(latex_without_number);
    let bbox = pt_box(100.0, 652.0, 300.0, 692.0);
    let mut doc = InternalDocument::default();
    let mut element = InternalElement::text(ElementKind::Formula, "a = b (7)", 0).with_page(1);
    element.bbox = Some(bbox);
    doc.elements.push(element);
    let mut formulas = vec![crate::types::Formula {
        latex: "a = b (7)".to_string(),
        bbox: Some(bbox),
        page: Some(1),
    }];
    let layout = crate::core::config::LayoutDetectionConfig {
        formula_model: Some(crate::core::config::layout::FormulaModel::LatexOcr),
        ..Default::default()
    };
    let context = super::FormulaContext {
        layout: std::borrow::Cow::Borrowed(&layout),
        model: layout.formula_model,
        vlm: None,
        content: &bytes::Bytes::copy_from_slice(&[]),
        reopen: Default::default(),
        cancel_token: None,
    };
    let detection = DetectionResult::new(612, 792, vec![det(LayoutClass::Formula, 100.0, 100.0)]);
    super::recognize_pdf_formula_regions(
        Some(&mut doc),
        &mut formulas,
        &[image::RgbImage::new(612, 792)],
        &[detection],
        &context,
        &mut Vec::new(),
    )
    .await
    .expect("recognition is not cancelled");

    assert_eq!(doc.elements[0].text, r"a=b \tag{7}");
    assert_eq!(formulas[0].latex, r"a=b \tag{7}");
}

/// The tag reaches Markdown inside the display math, where KaTeX and MathJax set it as the number.
#[test]
fn a_tagged_formula_keeps_its_tag_in_display_math() {
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    let mut doc = InternalDocument::default();
    doc.elements
        .push(InternalElement::text(ElementKind::Formula, r"a=b \tag{7}", 0));
    let markdown = crate::rendering::render_markdown(&doc);
    assert!(markdown.contains("$$\na=b \\tag{7}\n$$"), "{markdown}");
}

fn failing_recognizer(
    _crop: &image::RgbImage,
    _accel: Option<&crate::core::config::AccelerationConfig>,
) -> Option<Result<Option<String>, String>> {
    Some(Err("session build failed".to_string()))
}

struct StubAcceleratedRecognizer;

impl Drop for StubAcceleratedRecognizer {
    fn drop(&mut self) {
        *crate::formula_recognition::STUB_ACCELERATED_RECOGNIZER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

/// A failed region keeps its text and the result says so, naming an explicit provider.
#[tokio::test]
#[serial_test::serial]
async fn a_failed_formula_recognition_adds_a_processing_warning_naming_the_provider() {
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    let _stub = StubAcceleratedRecognizer;
    *crate::formula_recognition::STUB_ACCELERATED_RECOGNIZER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(failing_recognizer);
    let bbox = pt_box(100.0, 652.0, 300.0, 692.0);
    let mut doc = InternalDocument::default();
    let mut element = InternalElement::text(ElementKind::Formula, "a = b", 0).with_page(1);
    element.bbox = Some(bbox);
    doc.elements.push(element);
    let mut formulas = vec![crate::types::Formula {
        latex: "a = b".to_string(),
        bbox: Some(bbox),
        page: Some(1),
    }];
    let layout = crate::core::config::LayoutDetectionConfig {
        formula_model: Some(crate::core::config::layout::FormulaModel::LatexOcr),
        acceleration: Some(crate::core::config::AccelerationConfig {
            provider: crate::core::config::ExecutionProviderType::CoreMl,
            ..Default::default()
        }),
        ..Default::default()
    };
    let context = super::FormulaContext {
        layout: std::borrow::Cow::Borrowed(&layout),
        model: layout.formula_model,
        vlm: None,
        content: &bytes::Bytes::copy_from_slice(&[]),
        reopen: Default::default(),
        cancel_token: None,
    };
    let detection = DetectionResult::new(612, 792, vec![det(LayoutClass::Formula, 100.0, 100.0)]);
    let (warnings, publishable) = crate::core::extractor::cacheability::scope(async {
        let warnings = super::recognize_pdf_formula_regions(
            Some(&mut doc),
            &mut formulas,
            &[image::RgbImage::new(612, 792)],
            &[detection],
            &context,
            &mut Vec::new(),
        )
        .await
        .expect("recognition is not cancelled");
        (
            warnings,
            crate::core::extractor::cacheability::can_publish_outer_result(),
        )
    })
    .await;
    crate::core::diagnostics::dedup_extend_warnings(&mut doc.processing_warnings, warnings);

    assert!(!publishable, "the document without its formula must not be cached");
    assert_eq!(doc.elements[0].text, "a = b");
    assert_eq!(doc.processing_warnings.len(), 1, "{:?}", doc.processing_warnings);
    let warning = &doc.processing_warnings[0];
    assert_eq!(warning.source, "formula_recognition");
    assert!(warning.message.contains("page 1"), "{}", warning.message);
    assert!(warning.message.contains("coreml"), "{}", warning.message);
}

#[test]
fn regions_are_placed_in_the_user_space_of_the_media_box() {
    use lopdf::{Document, Object, dictionary};

    for (bottom, expected) in [
        (0, pt_box(0.0, 396.0, 306.0, 792.0)),
        (100, pt_box(0.0, 496.0, 306.0, 892.0)),
    ] {
        let mut pdf = Document::with_version("1.7");
        let pages = pdf.new_object_id();
        let page = pdf.add_object(dictionary! {"Type"=>"Page", "Parent"=>pages,
        "MediaBox"=>vec![0.into(), bottom.into(), 612.into(), (bottom + 792).into()]});
        pdf.objects.insert(
            pages,
            Object::Dictionary(dictionary! {"Type"=>"Pages", "Kids"=>vec![page.into()], "Count"=>1}),
        );
        let root = pdf.add_object(dictionary! {"Type"=>"Catalog", "Pages"=>pages});
        pdf.trailer.set("Root", root);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).expect("fixture serializes");
        let document = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("fixture opens");
        let region = LayoutDetection::new(LayoutClass::Formula, 0.9, BBox::new(0.0, 0.0, 306.0, 396.0));

        let points = super::regions_in_points(&[&region], (612, 792), super::page_box_pt(&document, 0));

        assert_eq!(points, [expected], "bottom {bottom}");
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[tokio::test]
#[serial_test::serial]
async fn a_formula_element_of_an_ocr_read_keeps_the_frame_of_its_page_image() {
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    use lopdf::{Document, Object, dictionary};

    let _stub = StubRecognizer;
    *crate::formula_recognition::STUB_RECOGNIZER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(latex_without_number);
    let layout = crate::core::config::LayoutDetectionConfig {
        formula_model: Some(crate::core::config::layout::FormulaModel::LatexOcr),
        ..Default::default()
    };
    // The detected region, from the page image's corner.
    let image_box = pt_box(100.0, 682.0, 110.0, 692.0);
    for (bottom, user_box) in [(0, image_box), (100, pt_box(100.0, 782.0, 110.0, 792.0))] {
        let mut pdf = Document::with_version("1.7");
        let pages = pdf.new_object_id();
        let page = pdf.add_object(dictionary! {"Type"=>"Page", "Parent"=>pages,
        "MediaBox"=>vec![0.into(), bottom.into(), 612.into(), (bottom + 792).into()]});
        pdf.objects.insert(
            pages,
            Object::Dictionary(dictionary! {"Type"=>"Pages", "Kids"=>vec![page.into()], "Count"=>1}),
        );
        let root = pdf.add_object(dictionary! {"Type"=>"Catalog", "Pages"=>pages});
        pdf.trailer.set("Root", root);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).expect("fixture serializes");
        let content = bytes::Bytes::from(bytes);
        let context = super::FormulaContext {
            layout: std::borrow::Cow::Borrowed(&layout),
            model: layout.formula_model,
            vlm: None,
            content: &content,
            reopen: Default::default(),
            cancel_token: None,
        };
        let mut paired = InternalElement::text(ElementKind::Formula, "a = b (7)", 0).with_page(1);
        paired.bbox = Some(image_box);

        // A read with a formula element, then one without: the second gets a synthesized element.
        for (elements, side_channel) in [(vec![paired], Vec::new()), (Vec::new(), vec![Some(user_box)])] {
            let mut doc = InternalDocument {
                elements,
                ..Default::default()
            };
            let mut formulas = Vec::new();
            let detection = DetectionResult::new(612, 792, vec![det(LayoutClass::Formula, 100.0, 100.0)]);

            super::recognize_pdf_formula_regions(
                Some(&mut doc),
                &mut formulas,
                &[image::RgbImage::new(612, 792)],
                &[detection],
                &context,
                &mut Vec::new(),
            )
            .await
            .expect("recognition is not cancelled");

            let boxes: Vec<_> = doc.elements.iter().map(|element| element.bbox).collect();
            assert_eq!(boxes, [Some(image_box)], "bottom {bottom}");
            let formula_boxes: Vec<_> = formulas.iter().map(|formula| formula.bbox).collect();
            assert_eq!(formula_boxes, side_channel, "bottom {bottom}");
        }
    }
}
