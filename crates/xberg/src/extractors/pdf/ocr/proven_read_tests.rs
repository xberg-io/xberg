use super::pipeline::{ProvenRead, judge_proven_read};
use super::rendering::{MIN_LEGIBLE_PROVEN_DPI, read_may_be_illegible};
use crate::core::config::OcrQualityThresholds;
use crate::types::ImagePreprocessingMetadata;

const CAUSE: &str = "the retry read was rejected as noise";

/// Twenty two-letter words: every one is fragmented, and the sample is above the word minimum.
fn fragmented_text() -> String {
    "ab ".repeat(20).trim().to_owned()
}

const PROSE: &str = "The river runs past the old mill and into the lake below the town where the farmers \
wait for the fields to dry each spring before the planting begins again";

fn thresholds(discard: bool) -> OcrQualityThresholds {
    OcrQualityThresholds {
        discard_suspected_ocr_noise: discard,
        ..Default::default()
    }
}

fn read(used_proven_source_dpi: bool, possibly_illegible: bool, warn_when_kept: bool) -> ProvenRead {
    ProvenRead {
        used_proven_source_dpi,
        possibly_illegible,
        page_idx: 0,
        warn_when_kept,
    }
}

struct Judged {
    text: String,
    warnings: Vec<String>,
    causes: Vec<String>,
}

fn judge(text: &str, read: ProvenRead, discard: bool) -> Judged {
    let mut warnings = Vec::new();
    let mut causes = Vec::new();
    let text = judge_proven_read(text.to_owned(), read, &thresholds(discard), &mut warnings, &mut causes);
    Judged {
        text,
        warnings: warnings
            .into_iter()
            .map(|warning| warning.message.into_owned())
            .collect(),
        causes,
    }
}

#[test]
fn a_noisy_read_of_a_possibly_illegible_image_is_dropped_whatever_the_policy() {
    for discard in [false, true] {
        let judged = judge(&fragmented_text(), read(true, true, true), discard);
        assert!(judged.text.is_empty(), "discard={discard}");
        assert_eq!(judged.causes, [CAUSE], "discard={discard}");
        assert!(judged.warnings.is_empty(), "discard={discard}");
    }
}

#[test]
fn a_clean_read_of_a_possibly_illegible_image_is_kept() {
    let judged = judge(PROSE, read(true, true, true), true);
    assert_eq!(judged.text, PROSE);
    assert!(judged.causes.is_empty() && judged.warnings.is_empty());
}

#[test]
fn a_noisy_read_of_an_unshrunk_image_is_kept_with_a_warning_unless_the_caller_discards() {
    let kept = judge(&fragmented_text(), read(true, false, true), false);
    assert_eq!(kept.text, fragmented_text());
    assert!(kept.causes.is_empty());
    assert_eq!(kept.warnings.len(), 1, "{:?}", kept.warnings);
    assert!(
        kept.warnings[0].contains("its text was retained"),
        "{:?}",
        kept.warnings
    );

    let discarded = judge(&fragmented_text(), read(true, false, false), true);
    assert!(discarded.text.is_empty());
    assert_eq!(discarded.causes, [CAUSE]);
    assert_eq!(discarded.warnings.len(), 1, "{:?}", discarded.warnings);
    assert!(
        discarded.warnings[0].contains("its text was discarded"),
        "{:?}",
        discarded.warnings
    );
}

#[test]
fn a_kept_read_warns_only_on_the_route_that_does_not_assess_afterwards() {
    let judged = judge(&fragmented_text(), read(true, false, false), false);
    assert_eq!(judged.text, fragmented_text());
    assert!(judged.warnings.is_empty(), "{:?}", judged.warnings);
}

#[test]
fn a_clean_read_of_an_unshrunk_image_is_kept_silently() {
    let judged = judge(PROSE, read(true, false, true), true);
    assert_eq!(judged.text, PROSE);
    assert!(judged.causes.is_empty() && judged.warnings.is_empty());
}

#[test]
fn an_empty_read_stays_empty_without_a_cause_or_warning() {
    for shrunk in [false, true] {
        let judged = judge("", read(true, shrunk, true), true);
        assert!(judged.text.is_empty());
        assert!(judged.causes.is_empty() && judged.warnings.is_empty());
    }
}

#[test]
fn rejected_reads_of_several_images_name_the_cause_once() {
    let mut warnings = Vec::new();
    let mut causes = Vec::new();
    for _ in 0..2 {
        let text = judge_proven_read(
            fragmented_text(),
            read(true, true, true),
            &thresholds(false),
            &mut warnings,
            &mut causes,
        );
        assert!(text.is_empty());
    }
    assert_eq!(causes, [CAUSE]);
}

#[test]
fn a_read_without_a_proven_resolution_is_left_to_the_page_policy() {
    for shrunk in [false, true] {
        let judged = judge(&fragmented_text(), read(false, shrunk, true), true);
        assert_eq!(judged.text, fragmented_text());
        assert!(judged.causes.is_empty() && judged.warnings.is_empty());
    }
}

fn metadata(scale_factor: f64, final_dpi: i32, dimension_clamped: bool) -> ImagePreprocessingMetadata {
    ImagePreprocessingMetadata {
        original_dimensions: (10200, 7200).into(),
        original_dpi: (300.0, 300.0).into(),
        target_dpi: 300,
        scale_factor,
        auto_adjusted: true,
        final_dpi,
        new_dimensions: None,
        resample_method: "test".to_owned(),
        dimension_clamped,
        calculated_dpi: None,
        skipped_resize: scale_factor >= 1.0,
        resize_error: None,
    }
}

#[test]
fn an_unshrunk_image_at_a_low_resolution_is_not_suspect() {
    assert!(
        !read_may_be_illegible(Some(&metadata(1.0, 90, false))),
        "an unshrunk image keeps its own low resolution"
    );
}

#[test]
fn a_plain_downscale_to_the_issue_2832_resolution_is_not_suspect() {
    assert!(!read_may_be_illegible(Some(&metadata(1.0, 300, false))));
    assert!(
        !read_may_be_illegible(Some(&metadata(0.4, 120, false))),
        "10200 px read at 120 dpi"
    );
    assert!(
        !read_may_be_illegible(Some(&metadata(0.34, MIN_LEGIBLE_PROVEN_DPI, false))),
        "at the floor"
    );
}

#[test]
fn a_clamp_a_resolution_below_the_floor_or_no_record_is_suspect() {
    assert!(
        read_may_be_illegible(Some(&metadata(0.34, 72, true))),
        "ad9c80bf0b's clamped tall scan"
    );
    assert!(read_may_be_illegible(Some(&metadata(1.0, 300, true))), "clamp alone");
    assert!(
        read_may_be_illegible(Some(&metadata(0.3, MIN_LEGIBLE_PROVEN_DPI - 1, false))),
        "below the floor without a clamp"
    );
    assert!(read_may_be_illegible(None), "no record of what was done");
}

/// Stated with literals on purpose: a test that restates the floor through
/// [`MIN_LEGIBLE_PROVEN_DPI`] cannot notice the constant moving (#2909).
#[test]
fn a_read_at_99_dpi_is_suspect_at_100_dpi_it_is_not() {
    assert!(
        read_may_be_illegible(Some(&metadata(0.34, 99, false))),
        "99 dpi is below the floor"
    );
    assert!(
        !read_may_be_illegible(Some(&metadata(0.34, 100, false))),
        "100 dpi is at the floor"
    );
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
mod collected_reads {
    use super::super::rendering::MIN_LEGIBLE_PROVEN_DPI;
    use super::{CAUSE, PROSE, fragmented_text, metadata, thresholds};
    use crate::core::config::{OcrConfig, OcrQualityThresholds};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Two-letter words, every one fragmented, below the word minimum of 20 on its own: one such
    /// read cannot be judged, two of them pooled can.
    fn small_noise() -> String {
        "ab ".repeat(12).trim().to_owned()
    }

    const SMALL_LABELS: &str = "A B C D E F G H I J K L";

    /// Why a scripted image's preparation left its read possibly illegible.
    #[derive(Clone)]
    enum Suspect {
        /// A dimension clamp.
        Clamped,
        /// A shrink below the legibility floor, without a clamp.
        BelowFloor,
    }

    /// One scripted read of one image.
    #[derive(Clone)]
    struct Read {
        content: String,
        /// `None` for an unshrunk image, which keeps its own resolution.
        suspect: Option<Suspect>,
        /// Carries a table and a formula besides its text.
        structured: bool,
        /// The mean confidence the backend reports for the read, on a 0 to 100 scale.
        confidence: Option<f64>,
    }

    fn read(content: impl Into<String>, suspect: Option<Suspect>, structured: bool) -> Read {
        Read {
            content: content.into(),
            suspect,
            structured,
            confidence: None,
        }
    }

    fn read_at(content: impl Into<String>, suspect: Option<Suspect>, confidence: f64) -> Read {
        Read {
            confidence: Some(confidence),
            ..read(content, suspect, false)
        }
    }

    /// Answers each call with the next scripted read, in call order.
    struct ScriptedBackend {
        reads: Vec<Read>,
        next: AtomicUsize,
    }

    impl Plugin for ScriptedBackend {
        fn name(&self) -> &str {
            "proven-read-scripted"
        }
        fn version(&self) -> String {
            "1".to_owned()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl OcrBackend for ScriptedBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                confidence_semantics: crate::plugins::ConfidenceSemantics::Legibility { scale_max: 100.0 },
                ..Default::default()
            }
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
            let scripted = &self.reads[self.next.fetch_add(1, Ordering::SeqCst)];
            let mut result = crate::ExtractedDocument {
                content: scripted.content.clone(),
                ..Default::default()
            };
            if scripted.structured {
                result.tables = vec![std::sync::Arc::new(crate::types::Table {
                    cells: vec![vec!["kept".to_owned()]],
                    ..Default::default()
                })];
                result.formulas = vec![crate::types::Formula {
                    latex: "x".to_owned(),
                    bbox: None,
                    page: None,
                }];
                result.ocr_internal_document = Some(super::super::document::flat_ocr_page_document(&fragmented_text()));
            }
            if let Some(confidence) = scripted.confidence {
                result
                    .metadata
                    .additional
                    .insert("mean_text_conf".into(), serde_json::json!(confidence));
            }
            result.metadata.image_preprocessing = Some(match scripted.suspect {
                Some(Suspect::Clamped) => metadata(0.34, 72, true),
                Some(Suspect::BelowFloor) => metadata(0.34, MIN_LEGIBLE_PROVEN_DPI - 1, false),
                None => metadata(1.0, 300, false),
            });
            Ok(result)
        }
    }

    #[tokio::test]
    async fn a_rejected_read_adds_no_text_table_or_formula() {
        let reads = vec![read(fragmented_text(), Some(Suspect::Clamped), true)];
        let outcome = recover(reads, false, Some(300.0), true).await;
        assert!(outcome.text.is_empty(), "{:?}", outcome.text);
        assert!(
            outcome.text_outside_tables.is_empty(),
            "{:?}",
            outcome.text_outside_tables
        );
        assert!(outcome.tables.is_empty(), "{:?}", outcome.tables);
        assert!(outcome.formulas.is_empty(), "{:?}", outcome.formulas);
        assert_eq!(outcome.failure_causes, [CAUSE]);
    }

    #[tokio::test]
    async fn an_empty_read_is_not_a_rejection_and_keeps_its_table_text() {
        let outcome = recover(vec![read("", Some(Suspect::Clamped), true)], false, Some(300.0), true).await;
        assert!(outcome.failure_causes.is_empty(), "{:?}", outcome.failure_causes);
        assert_eq!(outcome.text_outside_tables, fragmented_text());
        assert_eq!(outcome.tables.len(), 1);
        assert_eq!(outcome.formulas.len(), 1);
    }

    #[tokio::test]
    async fn a_read_without_a_proven_resolution_is_left_to_the_page_policy() {
        let outcome = recover(
            vec![read(fragmented_text(), Some(Suspect::Clamped), true)],
            false,
            None,
            true,
        )
        .await;
        assert_eq!(outcome.text, fragmented_text());
        assert_eq!(outcome.tables.len(), 1);
        assert!(outcome.failure_causes.is_empty(), "{:?}", outcome.failure_causes);
    }

    #[tokio::test]
    async fn a_route_without_a_policy_keeps_every_read() {
        let reads = vec![read(fragmented_text(), Some(Suspect::Clamped), true)];
        let outcome = recover(reads, false, Some(300.0), false).await;
        assert_eq!(outcome.text, fragmented_text());
        assert_eq!(outcome.tables.len(), 1);
        assert!(outcome.failure_causes.is_empty(), "{:?}", outcome.failure_causes);
    }

    #[tokio::test]
    async fn small_clamped_reads_that_pool_into_noise_are_rejected_together() {
        let reads = vec![read(small_noise(), Some(Suspect::Clamped), true); 2];
        let outcome = recover(reads, false, Some(300.0), true).await;
        assert!(outcome.text.is_empty(), "{:?}", outcome.text);
        assert!(
            outcome.text_outside_tables.is_empty(),
            "{:?}",
            outcome.text_outside_tables
        );
        assert!(outcome.tables.is_empty() && outcome.formulas.is_empty());
        assert_eq!(outcome.failure_causes, [CAUSE]);
    }

    /// Pins the per-image judgment's `possibly_illegible` argument: the read is suspect because
    /// its own preparation shrank it below the floor, with no clamp, so a noisy read is dropped
    /// before the page policy could keep it.
    #[tokio::test]
    async fn a_noisy_read_shrunk_below_the_legibility_floor_is_dropped_per_image() {
        let reads = vec![read(fragmented_text(), Some(Suspect::BelowFloor), false)];
        let outcome = recover(reads, false, Some(300.0), true).await;
        assert!(outcome.text.is_empty(), "{:?}", outcome.text);
        assert!(outcome.tables.is_empty() && outcome.formulas.is_empty());
        assert_eq!(outcome.failure_causes, [CAUSE]);
    }

    #[tokio::test]
    async fn a_noisy_unshrunk_read_survives_the_per_image_verdict_when_noise_is_kept() {
        let original = fragmented_text();
        let reads = vec![read(original.clone(), None, true)];
        let outcome = recover(reads, false, Some(300.0), true).await;
        assert_eq!(outcome.text, original);
        assert_eq!(outcome.tables.len(), 1);
        assert_eq!(outcome.tables[0].cells, [vec!["kept"]]);
        assert_eq!(outcome.formulas.len(), 1);
        assert_eq!(outcome.formulas[0].latex, "x");
        assert_eq!(outcome.failure_causes.len(), 0);
    }

    /// Pins the pooled judgment's `possibly_illegible` argument: the pool's members are suspect
    /// below the floor, so their pooled garbage is judged as such and rejected, not kept by the
    /// page policy.
    #[tokio::test]
    async fn small_below_floor_reads_that_pool_into_noise_are_rejected_together() {
        let reads = vec![read(small_noise(), Some(Suspect::BelowFloor), true); 2];
        let outcome = recover(reads, false, Some(300.0), true).await;
        assert!(outcome.text.is_empty(), "{:?}", outcome.text);
        assert!(
            outcome.text_outside_tables.is_empty(),
            "{:?}",
            outcome.text_outside_tables
        );
        assert!(outcome.tables.is_empty() && outcome.formulas.is_empty());
        assert_eq!(outcome.failure_causes, [CAUSE]);
    }

    #[tokio::test]
    async fn one_small_clamped_read_stays_below_the_word_minimum() {
        let reads = vec![read(small_noise(), Some(Suspect::Clamped), true)];
        let outcome = recover(reads, false, Some(300.0), true).await;
        assert_eq!(outcome.text, small_noise());
        assert_eq!(outcome.tables.len(), 1);
        assert!(outcome.failure_causes.is_empty(), "{:?}", outcome.failure_causes);
    }

    #[tokio::test]
    async fn small_unshrunk_reads_follow_the_discard_policy_once_pooled() {
        let reads = || vec![read(small_noise(), None, true), read(small_noise(), None, true)];
        let discarded = recover(reads(), true, Some(300.0), true).await;
        assert!(discarded.text.is_empty(), "{:?}", discarded.text);
        assert!(discarded.tables.is_empty());
        assert_eq!(discarded.failure_causes, [CAUSE]);
        assert_eq!(discarded.warnings.len(), 1, "{:?}", discarded.warnings);

        let kept = recover(reads(), false, Some(300.0), true).await;
        assert_eq!(kept.text, format!("{}\n\n{}", small_noise(), small_noise()));
        assert_eq!(kept.tables.len(), 2);
        assert!(kept.failure_causes.is_empty(), "{:?}", kept.failure_causes);
    }

    #[tokio::test]
    async fn a_small_labels_read_is_kept_beside_pooled_garbage_of_the_other_kind() {
        let reads = vec![
            read(small_noise(), Some(Suspect::Clamped), true),
            read(SMALL_LABELS, None, true),
            read(small_noise(), Some(Suspect::Clamped), true),
        ];
        let outcome = recover(reads, true, Some(300.0), true).await;
        assert_eq!(outcome.text, SMALL_LABELS);
        assert_eq!(outcome.tables.len(), 1);
        assert_eq!(outcome.failure_causes, [CAUSE]);
    }

    #[tokio::test]
    async fn kept_reads_keep_their_paint_order_whether_pooled_or_not() {
        let first = "The river runs past the old mill";
        let last = "The farmers wait for the fields to dry";
        let reads = vec![
            read(first, None, false),
            read(PROSE, None, false),
            read(last, None, false),
        ];
        let outcome = recover(reads, true, Some(300.0), true).await;
        assert_eq!(outcome.text, format!("{first}\n\n{PROSE}\n\n{last}"));
    }

    /// Thirty words of prose with no fragmented word: only its confidence can make it suspect.
    fn legible() -> &'static str {
        PROSE
    }

    /// The page-level gate, one read at a time. Each case is a (confidence, clamp, discard) point
    /// and whether the gate refuses the read.
    #[tokio::test]
    async fn a_low_confidence_read_is_refused_only_when_the_caller_discards_noise() {
        for (clamped, confidence, discard, refused) in [
            (false, 40.0, false, false),
            (false, 40.0, true, true),
            (false, 90.0, true, false),
            (false, 90.0, false, false),
            (true, 40.0, false, true),
            (true, 40.0, true, true),
            (true, 90.0, false, false),
        ] {
            let suspect = clamped.then_some(Suspect::Clamped);
            for warn_when_kept in [Some(false), Some(true)] {
                let outcome = recover_with(
                    vec![read_at(legible(), suspect.clone(), confidence)],
                    discard,
                    Some(300.0),
                    warn_when_kept,
                )
                .await;
                assert_eq!(
                    outcome.read_is_noise, refused,
                    "clamped {clamped}, confidence {confidence}, discard {discard}"
                );
                assert_eq!(outcome.text, legible());
            }
        }
    }

    /// The route of the page-level OCR passes the caller's thresholds and no proven resolution:
    /// the per-image verdict stays off, the gate still follows the caller's policy.
    #[tokio::test]
    async fn a_route_without_a_proven_resolution_still_gates_by_the_callers_policy() {
        for (discard, refused) in [(false, false), (true, true)] {
            let outcome = recover_with(vec![read_at(legible(), None, 40.0)], discard, None, Some(false)).await;
            assert_eq!(outcome.read_is_noise, refused, "discard {discard}");
            assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
            assert!(outcome.failure_causes.is_empty(), "{:?}", outcome.failure_causes);
        }
    }

    /// Fragmented words alone are decided by the per-image verdict, not by the gate, unless the
    /// render was clamped.
    #[tokio::test]
    async fn a_fragmented_read_is_refused_by_the_gate_only_when_clamped() {
        for (suspect, refused) in [(None, false), (Some(Suspect::Clamped), true)] {
            let outcome = recover_with(vec![read(fragmented_text(), suspect, false)], false, None, Some(false)).await;
            assert_eq!(outcome.read_is_noise, refused);
        }
    }

    /// The gate answers for the caller: a confident fragmented read is left to the page policy
    /// even when the caller discards noise, because only low confidence refuses it here.
    #[tokio::test]
    async fn a_confident_fragmented_read_is_not_refused_when_the_caller_discards_noise() {
        for discard in [false, true] {
            let outcome = recover_with(vec![read_at(fragmented_text(), None, 90.0)], discard, None, Some(false)).await;
            assert!(!outcome.read_is_noise, "discard {discard}");
            assert_eq!(outcome.text, fragmented_text());
        }
        let low = recover_with(vec![read_at(fragmented_text(), None, 40.0)], true, None, Some(false)).await;
        assert!(low.read_is_noise);
    }

    /// An empty read leaves the page unread, not refused, whatever its clamp or confidence say:
    /// the gate has no text to call noise.
    #[tokio::test]
    async fn an_empty_read_is_never_refused_as_noise() {
        for discard in [false, true] {
            let outcome = recover_with(
                vec![read_at("", Some(Suspect::Clamped), 40.0)],
                discard,
                Some(300.0),
                Some(false),
            )
            .await;
            assert!(outcome.text.trim().is_empty());
            assert!(!outcome.read_is_noise, "discard {discard}");
        }
    }

    /// A clamped read that holds a table and a formula but no text is kept by the per-image verdict.
    /// Thresholds that call every text fragmented still leave it unrefused: only the empty-text
    /// guard decides this input. ~keep
    #[tokio::test]
    async fn a_table_only_read_is_not_refused_even_when_every_text_counts_as_fragmented() {
        let always_fragmented = OcrQualityThresholds {
            min_words_for_ocr_output_check: 0,
            max_ocr_output_fragmented_word_ratio: 0.0,
            ..thresholds(true)
        };
        let table_only = Read {
            confidence: Some(40.0),
            ..read("", Some(Suspect::Clamped), true)
        };
        let outcome = recover_under(vec![table_only], always_fragmented, Some(300.0), Some(false)).await;
        assert!(outcome.text.trim().is_empty());
        assert!(!outcome.read_is_noise);
    }

    fn retained_warning() -> crate::types::ProcessingWarning {
        crate::types::ProcessingWarning {
            source: std::borrow::Cow::Borrowed("ocr"),
            message: std::borrow::Cow::Borrowed(
                "Page 1 reads as noise; its text was retained. Set discard_suspected_ocr_noise to true to discard suspected noise.",
            ),
        }
    }

    /// A caller that refuses the read drops the "text was retained" warnings; a caller that keeps
    /// it keeps them, and an unrelated warning stays either way.
    #[test]
    fn only_a_caller_that_refuses_a_read_drops_its_retained_warnings() {
        let other = crate::types::ProcessingWarning {
            source: std::borrow::Cow::Borrowed("ocr"),
            message: std::borrow::Cow::Borrowed("another warning"),
        };
        let warnings = || vec![retained_warning(), other.clone()];
        let refused = super::super::rendering::warnings_after_gate(true, false, warnings());
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!(refused[0].message, "another warning");
        let kept = super::super::rendering::warnings_after_gate(false, false, warnings());
        assert_eq!(kept.len(), 2, "{kept:?}");
    }

    /// A refused read that still adds tables keeps exactly one warning, which says its text was
    /// discarded and its tables kept and never that text was retained; an unrelated warning stays.
    #[test]
    fn a_refused_read_that_adds_tables_keeps_one_warning_naming_the_discarded_text() {
        let other = crate::types::ProcessingWarning {
            source: std::borrow::Cow::Borrowed("ocr"),
            message: std::borrow::Cow::Borrowed("another warning"),
        };
        let warnings = vec![retained_warning(), retained_warning(), other];
        let gated = super::super::rendering::warnings_after_gate(true, true, warnings);
        assert_eq!(gated.len(), 2, "{gated:?}");
        assert_eq!(gated[1].message, "another warning");
        let table_warning = &gated[0].message;
        assert!(table_warning.starts_with("Page 1 reads as noise;"), "{table_warning}");
        assert!(
            table_warning.ends_with("its text was discarded and its tables were kept."),
            "{table_warning}"
        );
        assert!(!table_warning.contains("retained"), "{table_warning}");
    }

    /// A refused read that adds tables but carries no retained-text warning gains none.
    #[test]
    fn a_refused_read_with_tables_and_no_warning_gains_none() {
        assert!(super::super::rendering::warnings_after_gate(true, true, Vec::new()).is_empty());
    }

    /// The shared retry reports a refused read with the warnings of its per-image verdict; the
    /// callers decide what to do with them.
    #[tokio::test]
    async fn the_shared_retry_reports_the_warning_of_a_read_it_flags_as_noise() {
        let reads = || {
            vec![
                read_at(legible(), Some(Suspect::Clamped), 40.0),
                read(fragmented_text(), None, false),
            ]
        };
        let flagged = recover_with(reads(), false, Some(300.0), Some(true)).await;
        assert!(flagged.read_is_noise);
        assert_eq!(flagged.warnings.len(), 1, "{:?}", flagged.warnings);

        let kept = recover_with(
            vec![read(fragmented_text(), None, false)],
            false,
            Some(300.0),
            Some(true),
        )
        .await;
        assert!(!kept.read_is_noise);
        assert_eq!(kept.warnings.len(), 1, "{:?}", kept.warnings);
        assert!(kept.warnings[0].message.contains("its text was retained"));
    }

    async fn recover(
        reads: Vec<Read>,
        discard: bool,
        source_dpi: Option<f64>,
        judged: bool,
    ) -> super::super::rendering::XObjectRecoveryOutcome {
        recover_with(reads, discard, source_dpi, judged.then_some(false)).await
    }

    /// `warn_when_kept` is `Some` when the route hands the caller's thresholds to the recovery.
    async fn recover_with(
        reads: Vec<Read>,
        discard: bool,
        source_dpi: Option<f64>,
        warn_when_kept: Option<bool>,
    ) -> super::super::rendering::XObjectRecoveryOutcome {
        recover_under(reads, thresholds(discard), source_dpi, warn_when_kept).await
    }

    async fn recover_under(
        reads: Vec<Read>,
        thresholds: OcrQualityThresholds,
        source_dpi: Option<f64>,
        warn_when_kept: Option<bool>,
    ) -> super::super::rendering::XObjectRecoveryOutcome {
        let images = (0..reads.len())
            .map(|index| {
                let mut image = crate::pdf::native::images::PageFallbackImage::placeholder_jpeg(index);
                image.source_dpi = source_dpi;
                image
            })
            .collect::<Vec<_>>();
        let backend: Arc<dyn OcrBackend> = Arc::new(ScriptedBackend {
            reads,
            next: AtomicUsize::new(0),
        });
        let mut budget = crate::extractors::security::SecurityBudget::from_limits(&Default::default());
        let mut context = super::super::pipeline::XObjectRecoveryContext::with_budget(
            crate::plugins::set::default_plugin_set(),
            &mut budget,
            None,
        );
        if let Some(warn_when_kept) = warn_when_kept {
            context.proven_read = Some(super::super::pipeline::ProvenReadPolicy {
                thresholds: &thresholds,
                warn_when_kept,
            });
        }
        super::super::rendering::recover_image_xobjects(&backend, &images, 0, 1, &OcrConfig::default(), context)
            .await
            .unwrap()
    }
}
