use super::vlm_escalation::{VlmEscalationBudget, is_first_requested, stage_admitted};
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

#[test]
fn an_unset_budget_never_limits_a_stage() {
    assert!(stage_admitted(None, false, "vlm", 0));
    assert!(stage_admitted(None, false, "vlm", 99));
}

#[test]
fn the_first_stage_is_never_an_escalation() {
    let budget = VlmEscalationBudget::new(0);
    assert!(stage_admitted(Some(&budget), true, "vlm", 0));
    assert_eq!(budget.admitted_pages(), 0);
}

#[test]
fn only_the_provider_vlm_backend_is_limited() {
    let budget = VlmEscalationBudget::new(0);
    assert!(stage_admitted(Some(&budget), false, "tesseract", 0));
    assert!(stage_admitted(Some(&budget), false, "paddleocr", 0));
    assert!(stage_admitted(Some(&budget), false, "candle-glm-ocr", 0));
    assert!(!stage_admitted(Some(&budget), false, "vlm", 0));
}

#[test]
fn a_later_vlm_stage_takes_a_slot_and_repeats_are_free() {
    let budget = VlmEscalationBudget::new(1);
    assert!(stage_admitted(Some(&budget), false, "vlm", 3));
    assert!(stage_admitted(Some(&budget), false, "vlm", 3));
    assert!(!stage_admitted(Some(&budget), false, "vlm", 4));
}

#[test]
fn a_refused_page_takes_no_slot() {
    let budget = VlmEscalationBudget::new(1);
    assert!(stage_admitted(Some(&budget), false, "vlm", 0));
    assert!(!stage_admitted(Some(&budget), false, "vlm", 1));
    assert_eq!(budget.admitted_pages(), 1);
    assert!(stage_admitted(Some(&budget), false, "vlm", 0));
}

#[test]
fn a_vlm_stage_is_not_first_requested_when_an_earlier_requested_stage_is_unavailable() {
    assert!(is_first_requested(0, "tesseract", Some("tesseract")));
    assert!(!is_first_requested(0, "vlm", Some("tesseract")));
    assert!(!is_first_requested(1, "vlm", Some("tesseract")));
    assert!(is_first_requested(0, "vlm", Some("vlm")));
    let budget = VlmEscalationBudget::new(0);
    let first = is_first_requested(0, "vlm", Some("tesseract"));
    assert!(!stage_admitted(Some(&budget), first, "vlm", 0));
}
