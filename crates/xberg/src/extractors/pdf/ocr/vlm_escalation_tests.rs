use super::vlm_escalation::{
    VlmEscalationBudget, admit_stage, is_first_requested, with_document_vlm_escalation_budget,
};
use std::sync::Arc;

#[test]
fn a_zero_limit_admits_no_page() {
    let budget = VlmEscalationBudget::new(0);
    assert!(!budget.try_admit(0));
    assert_eq!(budget.admitted_pages(), 0);
}

#[test]
fn pages_beyond_the_limit_are_refused() {
    let budget = VlmEscalationBudget::new(2);
    assert!(budget.try_admit(0));
    assert!(budget.try_admit(1));
    assert!(!budget.try_admit(2));
    assert_eq!(budget.admitted_pages(), 2);
}

#[test]
fn a_page_below_the_limit_is_admitted() {
    let budget = VlmEscalationBudget::new(3);
    assert!(budget.try_admit(7));
    assert_eq!(budget.admitted_pages(), 1);
}

#[test]
fn a_page_attempted_again_counts_once() {
    let budget = VlmEscalationBudget::new(1);
    assert!(budget.try_admit(4));
    assert!(budget.try_admit(4));
    assert!(budget.try_admit(4));
    assert_eq!(budget.admitted_pages(), 1);
    assert!(!budget.try_admit(5));
}

#[test]
fn a_refused_page_stays_refused() {
    let budget = VlmEscalationBudget::new(1);
    assert!(budget.try_admit(0));
    assert!(!budget.try_admit(1));
    assert!(!budget.try_admit(1));
}

#[test]
fn concurrent_pages_never_exceed_the_limit() {
    let budget = Arc::new(VlmEscalationBudget::new(5));
    let handles: Vec<_> = (0..64)
        .map(|page| {
            let budget = Arc::clone(&budget);
            std::thread::spawn(move || budget.try_admit(page))
        })
        .collect();
    let admitted = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .filter(|admitted| *admitted)
        .count();
    assert_eq!(admitted, 5);
    assert_eq!(budget.admitted_pages(), 5);
}

fn page(page: usize) -> impl FnOnce() -> Option<std::ops::Range<usize>> {
    move || Some(page..page + 1)
}

fn admitted(budget: Option<&VlmEscalationBudget>, first: bool, backend: &str, page_index: usize) -> bool {
    admit_stage(budget, first, backend, page(page_index)).is_ok()
}

#[test]
fn an_unset_budget_never_limits_a_stage() {
    assert!(admitted(None, false, "vlm", 0));
    assert!(admitted(None, false, "vlm", 99));
}

#[test]
fn the_first_stage_is_never_an_escalation() {
    let budget = VlmEscalationBudget::new(0);
    assert!(admitted(Some(&budget), true, "vlm", 0));
    assert_eq!(budget.admitted_pages(), 0);
}

#[test]
fn only_the_provider_vlm_backend_is_limited() {
    let budget = VlmEscalationBudget::new(0);
    assert!(admitted(Some(&budget), false, "tesseract", 0));
    assert!(admitted(Some(&budget), false, "paddleocr", 0));
    assert!(admitted(Some(&budget), false, "candle-glm-ocr", 0));
    assert!(!admitted(Some(&budget), false, "vlm", 0));
}

#[test]
fn a_later_vlm_stage_takes_a_slot_and_repeats_are_free() {
    let budget = VlmEscalationBudget::new(1);
    assert!(admitted(Some(&budget), false, "vlm", 3));
    assert!(admitted(Some(&budget), false, "vlm", 3));
    assert!(!admitted(Some(&budget), false, "vlm", 4));
}

#[test]
fn a_refused_page_takes_no_slot() {
    let budget = VlmEscalationBudget::new(1);
    assert!(admitted(Some(&budget), false, "vlm", 0));
    assert!(!admitted(Some(&budget), false, "vlm", 1));
    assert_eq!(budget.admitted_pages(), 1);
    assert!(admitted(Some(&budget), false, "vlm", 0));
}

#[test]
fn a_vlm_stage_is_not_first_requested_when_an_earlier_requested_stage_is_unavailable() {
    assert!(is_first_requested(0, "tesseract", Some("tesseract")));
    assert!(!is_first_requested(0, "vlm", Some("tesseract")));
    assert!(!is_first_requested(1, "vlm", Some("tesseract")));
    assert!(is_first_requested(0, "vlm", Some("vlm")));
    let budget = VlmEscalationBudget::new(0);
    let first = is_first_requested(0, "vlm", Some("tesseract"));
    assert!(!admitted(Some(&budget), first, "vlm", 0));
}

#[test]
fn a_run_over_several_pages_takes_every_slot_or_none() {
    let budget = VlmEscalationBudget::new(3);
    assert!(budget.try_admit(0));
    assert!(
        !budget.try_admit_all(1..4),
        "pages 1-3 with page 0 would need four slots"
    );
    assert_eq!(budget.admitted_pages(), 1);
    assert!(budget.try_admit_all(0..3), "page 0 already holds its slot");
    assert_eq!(budget.admitted_pages(), 3);
    assert!(!budget.try_admit(3));
}

#[test]
fn a_whole_document_run_is_refused_with_the_pages_it_would_send() {
    let budget = VlmEscalationBudget::new(2);
    let refusal = admit_stage(Some(&budget), false, "vlm", || Some(0..3)).unwrap_err();
    assert_eq!(
        refusal,
        "VLM escalation skipped for pages 1-3: reading them in one call would exceed the per-document limit of \
         2 pages."
    );
    assert_eq!(budget.admitted_pages(), 0);
    assert!(admit_stage(Some(&budget), false, "vlm", || Some(0..2)).is_ok());
    assert_eq!(budget.admitted_pages(), 2);
}

#[test]
fn a_run_whose_pages_cannot_be_counted_is_refused() {
    let budget = VlmEscalationBudget::new(10);
    let refusal = admit_stage(Some(&budget), false, "vlm", || None).unwrap_err();
    assert!(refusal.contains("could not be counted"), "{refusal}");
    assert_eq!(budget.admitted_pages(), 0);
}

#[test]
fn every_spelling_of_the_vlm_backend_is_counted_against_the_budget() {
    let budget = VlmEscalationBudget::new(0);
    let expected = Err("VLM escalation skipped for page 1: the per-document limit of 0 pages was reached.".to_string());
    for backend in ["vlm", "VLM", "Vlm"] {
        assert_eq!(
            admit_stage(Some(&budget), false, backend, page(0)),
            expected,
            "{backend}"
        );
    }
}

#[test]
fn the_pages_of_an_unlimited_stage_are_never_counted() {
    let budget = VlmEscalationBudget::new(0);
    assert!(
        admit_stage(Some(&budget), true, "vlm", || unreachable!(
            "a first stage is not counted"
        ))
        .is_ok()
    );
    assert!(
        admit_stage(Some(&budget), false, "tesseract", || unreachable!(
            "a local stage is not counted"
        ))
        .is_ok()
    );
    assert!(admit_stage(None, false, "vlm", || unreachable!("no budget counts nothing")).is_ok());
}

#[test]
fn a_document_budget_is_installed_from_the_limit_and_replaces_an_inherited_one() {
    use crate::core::config::{ExtractionConfig, OcrConfig};

    let unlimited = ExtractionConfig::default();
    assert!(
        with_document_vlm_escalation_budget(&unlimited)
            .runtime
            .vlm_escalation_budget
            .is_none()
    );

    let limited = ExtractionConfig {
        ocr: Some(OcrConfig {
            vlm_escalation_max_pages: Some(2),
            ..Default::default()
        }),
        ..Default::default()
    };
    let parent = with_document_vlm_escalation_budget(&limited).into_owned();
    let parent_budget = parent
        .runtime
        .vlm_escalation_budget
        .clone()
        .expect("a limit installs a budget");
    assert_eq!(parent_budget.limit(), 2);
    assert!(parent_budget.try_admit(0));

    let child = with_document_vlm_escalation_budget(&parent);
    let child_budget = child
        .runtime
        .vlm_escalation_budget
        .as_ref()
        .expect("the child gets its own budget");
    assert!(!Arc::ptr_eq(child_budget, &parent_budget));
    assert_eq!(child_budget.admitted_pages(), 0);

    let unset_child = ExtractionConfig {
        ocr: None,
        ..parent.clone()
    };
    assert!(
        with_document_vlm_escalation_budget(&unset_child)
            .runtime
            .vlm_escalation_budget
            .is_none(),
        "a document without a limit drops an inherited budget"
    );
}

#[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
#[test]
fn explicit_region_allowance_uses_priority_order_and_first_stage_on_ties() {
    use super::vlm_escalation::region_budget;
    use crate::core::config::{ExtractionConfig, OcrConfig, VlmFallbackPolicy};
    use serde_json::json;

    for (first, second, expected_budget) in [
        (("tesseract", 20), ("vlm", 100), false),
        (("vlm", 20), ("tesseract", 100), true),
        (("vlm", 100), ("tesseract", 100), false),
        (("tesseract", 100), ("vlm", 100), true),
    ] {
        let ocr = OcrConfig {
            backend: "tesseract".into(),
            vlm_escalation_max_pages: Some(0),
            vlm_fallback: VlmFallbackPolicy::OnLowQuality { quality_threshold: 1.0 },
            pipeline: Some(
                serde_json::from_value(json!({
                    "stages": [
                        {"backend": first.0, "priority": first.1},
                        {"backend": second.0, "priority": second.1}
                    ]
                }))
                .unwrap(),
            ),
            ..Default::default()
        };
        let config = ExtractionConfig {
            ocr: Some(ocr),
            ..Default::default()
        };
        let config = with_document_vlm_escalation_budget(&config);
        assert_eq!(
            region_budget(&config).is_some(),
            expected_budget,
            "{first:?} then {second:?}"
        );
    }
}

#[test]
fn views_of_one_budget_share_the_limit_and_the_admitted_pages() {
    let budget = VlmEscalationBudget::new(2);
    let first = budget.starting_at(0);
    let second = budget.starting_at(1);
    let third = budget.starting_at(2);
    assert!(admitted(Some(&first), false, "vlm", 0));
    assert!(admitted(Some(&second), false, "vlm", 0));
    assert!(
        !admitted(Some(&third), false, "vlm", 0),
        "the third frame finds both slots taken"
    );
    assert_eq!(budget.admitted_pages(), 2, "the views add no counter of their own");
    assert!(
        admitted(Some(&second), false, "vlm", 0),
        "a frame read again keeps its slot"
    );
    assert_eq!(budget.admitted_pages(), 2);
}

#[test]
fn a_view_names_the_document_pages_of_its_frame() {
    let budget = VlmEscalationBudget::new(8);
    assert_eq!(budget.document_pages(0..1), 0..1);
    let view = budget.starting_at(2);
    assert_eq!(view.document_pages(0..1), 2..3);
    assert_eq!(view.document_pages(1..3), 3..5);
    assert_eq!(view.starting_at(1).document_pages(0..1), 3..4, "shifts add up");
    assert_eq!(view.limit(), 8);
}

#[test]
fn a_view_admits_and_refuses_by_the_document_page_of_its_frame() {
    let budget = VlmEscalationBudget::new(1);
    let frame_one = budget.starting_at(1);
    assert!(admitted(Some(&frame_one), false, "vlm", 0));
    assert!(
        !admitted(Some(&budget), false, "vlm", 2),
        "document page 3 needs a second slot"
    );
    assert!(
        admitted(Some(&budget), false, "vlm", 1),
        "document page 2 is the page frame one already holds"
    );
    let refusal = admit_stage(Some(&budget.starting_at(3)), false, "vlm", page(0)).unwrap_err();
    assert!(refusal.contains("page 4:"), "the warning names the frame: {refusal}");
}

#[test]
fn a_frame_without_a_budget_keeps_the_config_it_was_given() {
    use super::vlm_escalation::for_frame;
    use crate::core::config::ExtractionConfig;
    use std::borrow::Cow;

    assert!(matches!(for_frame(&ExtractionConfig::default(), 3), Cow::Borrowed(_)));
}

#[test]
fn a_frame_config_shares_the_budget_of_its_document() {
    use super::vlm_escalation::for_frame;
    use crate::core::config::{ExtractionConfig, OcrConfig};

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            vlm_escalation_max_pages: Some(1),
            ..Default::default()
        }),
        ..Default::default()
    };
    let document = with_document_vlm_escalation_budget(&config).into_owned();
    let frame_two = for_frame(&document, 1);
    let frame_three = for_frame(&document, 2);
    let budget = |config: &crate::core::config::ExtractionConfig| config.runtime.vlm_escalation_budget.clone().unwrap();
    assert!(admitted(Some(&budget(&frame_two)), false, "vlm", 0));
    assert!(!admitted(Some(&budget(&frame_three)), false, "vlm", 0));
    assert_eq!(budget(&document).admitted_pages(), 1);
}
