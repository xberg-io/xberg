use super::*;
use xberg_native_pdf::geometry::Rect;

fn span(text: &str, x: f32, y: f32, width: f32, size: f32) -> TextSpan {
    TextSpan {
        text: text.to_owned(),
        bbox: Rect::new(x, y, width, size),
        font_size: size,
        mcid_scope: Some(xberg_native_pdf::structure::McidScope::Page(0)),
        ..Default::default()
    }
}

fn page(spans: Vec<TextSpan>) -> NativePageSegments {
    NativePageSegments::from_final_spans(spans, &HashMap::new(), ArtifactRetention::default())
}

#[test]
fn should_attach_a_numeric_suffix_with_only_glyph_edge_overhang() {
    let mut base = span("R", 100.0, 700.0, 20.0, 12.0);
    base.sequence = 30;
    base.provenance = Some(MappingProvenance::ToUnicode);
    let mut script = span("2", 119.96, 704.5, 4.0, 8.0);
    script.sequence = 31;
    script.provenance = Some(MappingProvenance::ToUnicode);
    assert_eq!(page(vec![base.clone(), script.clone()]).owners.len(), 1);

    script.sequence = 32;
    assert_eq!(page(vec![base.clone(), script.clone()]).owners.len(), 1);

    script.sequence = 33;
    assert_eq!(page(vec![base.clone(), script.clone()]).owners.len(), 0);

    script.sequence = 32;
    script.mcid_scope = Some(xberg_native_pdf::structure::McidScope::Page(1));
    assert_eq!(page(vec![base.clone(), script.clone()]).owners.len(), 0);
    script.mcid_scope = base.mcid_scope.clone();

    script.sequence = 31;
    script.bbox.x = 119.9;
    assert_eq!(page(vec![base, script]).owners.len(), 0);
}

#[test]
fn should_attach_an_unsigned_exponent_to_an_indented_variable_across_an_empty_source_gap() {
    let mut base = span(" c", 100.0, 700.0, 20.0, 12.0);
    base.offset_semantic = true;
    base.sequence = 30;
    base.provenance = Some(MappingProvenance::ToUnicode);
    let mut script = span("2", 119.997, 704.34, 4.0, 8.0);
    script.sequence = 32;
    script.provenance = base.provenance;
    let mut label = span("9.", 90.0, 700.0, 10.0, 12.0);
    label.sequence = 29;
    label.provenance = base.provenance;
    let mut operator = span("−", 127.0, 700.0, 9.0, 12.0);
    operator.sequence = 33;
    operator.provenance = base.provenance;
    let with_context = |base, script| vec![label.clone(), base, script, operator.clone()];
    assert_eq!(page(with_context(base.clone(), script.clone())).owners.len(), 1);

    for unsupported in ["  c", " ac", " 9", "c "] {
        let mut other = base.clone();
        other.text = unsupported.into();
        assert!(
            page(with_context(other, script.clone())).owners.is_empty(),
            "{unsupported}"
        );
    }
    let mut intervening = span("unrelated", 300.0, 600.0, 40.0, 12.0);
    intervening.sequence = 31;
    let mut occupied = with_context(base.clone(), script.clone());
    occupied.push(intervening);
    assert!(page(occupied).owners.is_empty());
    script.text = "−2".into();
    assert!(page(with_context(base, script)).owners.is_empty());
}

#[test]
fn should_leave_an_independent_marker_beside_an_indented_list_variable() {
    let mut label = span("9.", 90.0, 700.0, 10.0, 12.0);
    label.sequence = 29;
    label.provenance = Some(MappingProvenance::ToUnicode);
    let mut base = span(" c", 100.0, 700.0, 20.0, 12.0);
    base.sequence = 30;
    base.offset_semantic = true;
    base.provenance = label.provenance;
    let mut marker = span("2", 119.997, 704.34, 4.0, 8.0);
    marker.sequence = 32;
    marker.provenance = label.provenance;
    let mut prose = span(" specimens were reviewed", 127.0, 700.0, 120.0, 12.0);
    prose.sequence = 33;
    prose.provenance = label.provenance;
    assert!(page(vec![label, base, marker, prose]).owners.is_empty());
}

#[test]
fn should_reject_a_numeric_suffix_when_the_source_gap_contains_a_span() {
    let mut base = span("R", 100.0, 700.0, 20.0, 12.0);
    base.sequence = 30;
    base.provenance = Some(MappingProvenance::ToUnicode);
    let mut suffix = span("2", 119.96, 704.5, 4.0, 8.0);
    suffix.sequence = 32;
    suffix.provenance = base.provenance;
    let mut intervening = span("unrelated", 300.0, 600.0, 40.0, 12.0);
    intervening.sequence = 31;
    intervening.provenance = base.provenance;
    assert!(page(vec![base, suffix, intervening]).owners.is_empty());
}

#[test]
fn should_reject_an_unrelated_record_in_the_overlapping_suffix_run() {
    let mut base = span("R", 100.0, 700.0, 20.0, 12.0);
    base.sequence = 30;
    base.provenance = Some(MappingProvenance::ToUnicode);
    let mut script = span("2", 119.96, 704.5, 4.0, 8.0);
    script.sequence = 31;
    script.provenance = base.provenance;
    let mut other = span("a", 124.06, 704.5, 4.0, 8.0);
    other.sequence = 90;
    other.provenance = base.provenance;
    assert!(page(vec![base, script, other]).owners.is_empty());
}

#[test]
fn should_require_source_continuity_through_a_signed_suffix_run() {
    let mut base = span("10", 100.0, 700.0, 20.0, 12.0);
    base.sequence = 30;
    base.provenance = Some(MappingProvenance::ToUnicode);
    let mut sign = span("−", 119.96, 704.5, 4.0, 8.0);
    sign.sequence = 32;
    sign.provenance = base.provenance;
    let mut digit = span("4", 123.96, 704.5, 4.0, 8.0);
    digit.sequence = 33;
    digit.provenance = base.provenance;
    assert_eq!(page(vec![base.clone(), sign.clone(), digit.clone()]).owners.len(), 2);

    let mut inferred = digit.clone();
    inferred.provenance = None;
    let mut other_marked_content = digit.clone();
    other_marked_content.mcid = Some(1);
    digit.split_boundary_before = true;
    let mut after_boundary = digit.clone();
    after_boundary.split_boundary_before = false;
    after_boundary.sequence += 1;
    for unsupported in [inferred, other_marked_content, after_boundary, digit] {
        assert!(page(vec![base.clone(), sign.clone(), unsupported]).owners.is_empty());
    }
}

#[test]
fn should_leave_measured_author_overlap_unsupported_regardless_of_final_offsets() {
    let mut base = span("Author", 94.298_01, 697.163, 91.206_23, 11.955_2);
    let script = span("1", 185.504_01, 701.501_04, 4.234_514, 7.970_1);
    assert!(script.bbox.x < base.bbox.right());
    assert_eq!(page(vec![base.clone(), script.clone()]).owners.len(), 0);
    base.char_widths = vec![base.bbox.width / 6.0; 6];
    assert_eq!(page(vec![base.clone(), script.clone()]).owners.len(), 0);
    base.char_x_offsets = vec![94.29801, 110.0, 125.0, 140.0, 155.0, 170.0];
    let captured = page(vec![base, script]);
    assert_eq!(
        captured.owners.len(),
        0,
        "final offsets do not certify their native provenance"
    );
    assert_eq!(captured.segments[1].baseline_y.to_bits(), 1143955473);
}

#[test]
fn should_leave_measured_ordinal_overlap_unsupported_regardless_of_final_offsets() {
    let mut base = span("1", 117.746, 661.49, 5.479_45, 10.958_9);
    let suffix = span("st", 123.225_006, 665.449, 5.116_690_6, 7.671_2);
    assert_eq!(page(vec![base.clone(), suffix.clone()]).owners.len(), 0);
    base.char_x_offsets = vec![base.bbox.x];
    assert_eq!(page(vec![base.clone(), suffix.clone()]).owners.len(), 0);
    base.text = "1 conference".to_owned();
    base.bbox.width = 80.0;
    base.char_x_offsets = (0..12).map(|i| base.bbox.x + i as f32 * 5.0).collect();
    assert_eq!(
        page(vec![base, suffix]).owners.len(),
        0,
        "interior insertion is unsupported"
    );
}

#[test]
fn should_attach_measured_ordinal_edge_overlap_only_with_adjacent_source() {
    let mut base = span("1", 117.746, 661.49, 5.479_45, 10.958_9);
    let mut suffix = span("st", 123.225_006, 665.449, 5.116_690_6, 7.671_2);
    base.provenance = Some(MappingProvenance::ToUnicode);
    suffix.provenance = base.provenance;
    suffix.sequence = 1;
    assert!(suffix.bbox.x < base.bbox.right());
    assert_eq!(page(vec![base.clone(), suffix.clone()]).owners.len(), 1);
    assert!(page(vec![base.clone(), base.clone(), suffix.clone()]).owners.is_empty());
    let mut wrong_ordinal = suffix.clone();
    wrong_ordinal.text = "nd".into();
    assert!(page(vec![base.clone(), wrong_ordinal]).owners.is_empty());
    suffix.sequence = 2;
    assert!(page(vec![base, suffix]).owners.is_empty());
}

#[test]
fn should_leave_measured_affiliation_prefix_unowned() {
    let marker = span("1", 89.537_994, 674.801, 4.234_514, 7.970_1);
    let base = span("University", 94.27, 670.463, 86.854_53, 11.955_2);
    let captured = page(vec![marker, base]);
    assert_eq!(captured.owners.len(), 0);
    assert_eq!(
        captured.segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
        ["1", "University"]
    );
}

#[test]
fn should_reject_ambiguous_bases_and_unrelated_small_raised_text() {
    let base = span("Author", 100.0, 700.0, 40.0, 12.0);
    let suffix = span("1", 140.0, 704.5, 4.0, 8.0);
    assert_eq!(page(vec![base.clone(), base.clone(), suffix.clone()]).owners.len(), 0);
    let mut other_column = suffix.clone();
    other_column.bbox.x = 350.0;
    assert_eq!(page(vec![base.clone(), other_column]).owners.len(), 0);
    let mut unrelated = suffix.clone();
    unrelated.bbox.y = 720.0;
    assert_eq!(page(vec![base.clone(), unrelated]).owners.len(), 0);
    let mut rotated = suffix.clone();
    rotated.rotation_degrees = 90.0;
    assert_eq!(page(vec![base.clone(), rotated]).owners.len(), 0);
    let ordinary_subscript = span("2", 140.0, 697.0, 4.0, 8.0);
    assert_eq!(page(vec![base, ordinary_subscript]).owners.len(), 0);
}

#[test]
fn owner_kinds_and_validity_follow_the_captured_owners() {
    let prose = page(vec![
        span("Author", 100.0, 700.0, 40.0, 12.0),
        span("names", 150.0, 700.0, 30.0, 12.0),
    ]);
    assert!(prose.owners.is_empty());
    assert!(!prose.has_script_owners());
    assert!(!prose.has_literal_primes());
    assert!(prose.valid_owners(&prose.segments).is_empty());

    let scripted = page(vec![
        span("Author", 100.0, 700.0, 40.0, 12.0),
        span("1", 140.0, 704.5, 4.0, 8.0),
        span(",", 144.0, 704.5, 2.0, 8.0),
        span("2", 146.0, 704.5, 4.0, 8.0),
    ]);
    assert_eq!(scripted.owners.len(), 3);
    assert!(scripted.has_script_owners());
    assert!(!scripted.has_literal_primes());
    assert_eq!(scripted.valid_owners(&scripted.segments).len(), 3);
}

#[test]
fn should_reject_changed_or_removed_endpoints_and_incomplete_runs() {
    let captured = page(vec![
        span("Author", 100.0, 700.0, 40.0, 12.0),
        span("1", 140.0, 704.5, 4.0, 8.0),
        span(",", 144.0, 704.5, 2.0, 8.0),
        span("2", 146.0, 704.5, 4.0, 8.0),
    ]);
    assert_eq!(captured.owners.len(), 3);
    assert_eq!(captured.valid_owners(&captured.segments).len(), 3);
    assert_eq!(captured.valid_owners(&captured.segments[..3]).len(), 0);
    let mut changed = captured.segments.clone();
    changed[0].text.push('!');
    assert_eq!(captured.valid_owners(&changed).len(), 0);
    let mut scoped = span("2", 140.0, 704.5, 4.0, 8.0);
    scoped.mcid_scope = Some(xberg_native_pdf::structure::McidScope::Page(1));
    assert_eq!(
        page(vec![span("Author", 100.0, 700.0, 40.0, 12.0), scoped])
            .owners
            .len(),
        0
    );
}

#[test]
fn should_reject_numeric_note_boundary_and_changed_scope_role_or_nonfinite_geometry() {
    let base = span("Parameter 1", 100.0, 700.0, 40.0, 12.0);
    let suffix = span("2", 140.0, 704.5, 4.0, 8.0);
    let note = span("2", 100.0, 300.0, 4.0, 8.0);
    let body = span("Independent footnote body", 108.0, 300.0, 100.0, 8.0);
    assert_eq!(page(vec![base.clone(), suffix.clone(), note, body]).owners.len(), 0);
    let mut nonfinite = suffix.clone();
    nonfinite.text_rise = f32::NAN;
    assert_eq!(page(vec![base.clone(), nonfinite]).owners.len(), 0);
    let mut role = suffix.clone();
    role.heading_level = Some(2);
    assert_eq!(page(vec![base.clone(), role]).owners.len(), 0);
    let mut mirrored = suffix;
    mirrored.mirrored = true;
    assert_eq!(page(vec![base, mirrored]).owners.len(), 0);
}

#[test]
fn should_reject_overlap_when_prior_script_rejoining_synthesizes_terminal_origins() {
    let mut original = span("AlphaBeta", 100.0, 700.0, 80.0, 12.0);
    original.char_widths = vec![80.0 / 9.0; 9];
    assert_eq!(
        original.char_x_offsets.len(),
        0,
        "the source has no native glyph origins"
    );
    let transformed = super::super::rejoin_inline_scripts_inner(
        vec![
            original,
            span("2", 140.0, 703.0, 4.0, 8.0),
            span("3", 179.9999, 704.5, 4.0, 8.0),
        ],
        ScriptGeometry::Preserve,
    );
    let fragment = transformed
        .iter()
        .find(|source| source.text == "Beta")
        .expect("earlier script splits the base");
    assert_eq!(
        fragment.char_x_offsets.len(),
        4,
        "split_span supplied width-scaled origins"
    );
    assert!(fragment.char_x_offsets.last().is_some_and(|origin| *origin < 179.9999));
    assert!(
        179.9999 < fragment.bbox.right(),
        "later marker overlaps the terminal fragment"
    );
    let captured = page(transformed);
    assert_eq!(
        captured.owners.len(),
        0,
        "transformed estimates cannot prove native terminal insertion"
    );
}

#[test]
fn should_reject_a_complete_run_when_later_member_has_a_different_unique_base() {
    let captured = page(vec![
        span("A", 100.0, 700.0, 40.0, 12.0),
        span("B", 110.0, 700.0, 34.0, 12.0),
        span("1", 140.0, 704.5, 4.0, 8.0),
        span("2", 144.0, 704.5, 4.0, 8.0),
    ]);
    let a_run: Vec<_> = captured
        .owners
        .iter()
        .filter(|owner| owner.base_ordinal == 0)
        .map(|owner| owner.script_ordinal)
        .collect();
    assert_eq!(
        a_run,
        Vec::<usize>::new(),
        "A cannot own a complete run whose second member belongs uniquely to B"
    );
    assert!(
        captured
            .owners
            .iter()
            .all(|owner| owner.base_ordinal == 1 && owner.script_ordinal == 3),
        "only an independently proved B suffix may survive conservative run rejection"
    );
}

#[test]
fn should_reject_complete_run_when_later_member_has_a_different_projected_role() {
    let mut later = span("2", 144.0, 704.5, 4.0, 8.0);
    later.mcid = Some(7);
    let roles = HashMap::from([(7, Some(2))]);
    let captured = NativePageSegments::from_final_spans(
        vec![
            span("A", 100.0, 700.0, 40.0, 12.0),
            span("1", 140.0, 704.5, 4.0, 8.0),
            later,
        ],
        &roles,
        ArtifactRetention::default(),
    );
    assert_eq!(captured.segments[0].assigned_role, None);
    assert_eq!(captured.segments[1].assigned_role, None);
    assert_eq!(captured.segments[2].assigned_role, Some(2));
    assert_eq!(
        captured.owners.len(),
        0,
        "each complete-run member must match the base's projected role"
    );
}

#[test]
fn should_accept_measured_nonoverlapping_ordinal_without_claiming_native_glyph_origins() {
    let base = span("4", 193.989_06, 599.699_04, 4.981_300_4, 9.962_6);
    let suffix = span("th", 198.971_05, 603.314, 5.425_617, 6.973_8);
    assert!(suffix.bbox.x > base.bbox.right());
    assert_eq!(base.char_x_offsets.len(), 0);
    let captured = page(vec![base, suffix]);
    assert_eq!(captured.owners.len(), 1);
    assert_eq!(
        (captured.owners[0].base_ordinal, captured.owners[0].script_ordinal),
        (0, 1)
    );
    assert_eq!(captured.segments[1].baseline_y.to_bits(), 1142346777);
}

#[test]
fn should_reject_complete_run_when_later_member_has_incompatible_native_context() {
    let ordinary = span("2", 144.0, 704.5, 4.0, 8.0);
    let mut scoped = ordinary.clone();
    scoped.mcid_scope = Some(xberg_native_pdf::structure::McidScope::Page(1));
    let mut heading = ordinary.clone();
    heading.heading_level = Some(2);
    let mut rotated = ordinary.clone();
    rotated.rotation_degrees = 90.0;
    let mut mirrored = ordinary;
    mirrored.mirrored = true;
    for later in [scoped, heading, rotated, mirrored] {
        let captured = page(vec![
            span("A", 100.0, 700.0, 40.0, 12.0),
            span("1", 140.0, 704.5, 4.0, 8.0),
            later,
        ]);
        assert_eq!(
            captured.owners.len(),
            0,
            "an incompatible member must invalidate the complete run"
        );
    }
}

#[test]
fn should_reject_a_raised_fraction_numerator_beside_a_baseline_delimiter() {
    if let Some(directory) = std::env::var_os("XBERG_SCRIPT_AMBIGUITY_RECEIPTS") {
        record_actual_ambiguous_native_owner_context(&std::path::PathBuf::from(directory));
    }
    let captured = page(vec![
        span("sin(", 100.0, 700.0, 40.0, 12.0),
        span("ω", 140.0, 704.5, 4.0, 8.0),
        span("2", 140.0, 695.5, 4.0, 8.0),
        span(")", 145.0, 700.0, 3.0, 12.0),
    ]);
    assert_eq!(captured.owners.len(), 0, "a stacked numerator is not a proved exponent");
}

#[test]
fn should_reject_stacked_counterparts_with_unproved_native_context_or_style() {
    let lower = span("2", 140.0, 695.5, 4.0, 8.0);
    let mut heading = lower.clone();
    heading.heading_level = Some(2);
    let mut scoped = lower.clone();
    scoped.mcid_scope = Some(xberg_native_pdf::structure::McidScope::Page(1));
    let mut rotated_page = lower.clone();
    rotated_page.page_rotation_applied = 90;
    let mut monospace = lower;
    monospace.is_monospace = true;
    let counts: Vec<_> = [heading, scoped, rotated_page, monospace]
        .into_iter()
        .map(|lower| {
            page(vec![
                span("sin(", 100.0, 700.0, 40.0, 12.0),
                span("ω", 140.0, 704.5, 4.0, 8.0),
                lower,
                span(")", 145.0, 700.0, 3.0, 12.0),
            ])
            .owners
            .len()
        })
        .collect();
    assert_eq!(
        counts,
        [0, 0, 0, 0],
        "unproved opposing context cannot make a stacked fraction into an exponent"
    );
}

#[test]
fn should_reject_a_decimal_cohort_with_a_nearby_unclaimed_point() {
    let captured = page(vec![
        span("10", 100.0, 700.0, 20.0, 12.0),
        span("2", 120.0, 704.5, 0.25, 8.0),
        span(".", 120.25, 704.500_06, 0.25, 8.0),
        span("58", 120.5, 704.5, 0.5, 8.0),
    ]);
    assert_eq!(
        captured.owners.len(),
        0,
        "a decimal point cannot be omitted from its cohort"
    );
}

#[test]
fn should_preserve_unpaired_greek_and_numeric_exponents() {
    for (base, script) in [("x", "ω"), ("10", "9")] {
        let captured = page(vec![
            span(base, 100.0, 700.0, 20.0, 12.0),
            span(script, 120.0, 704.5, 4.0, 8.0),
            span("unrelated lower text", 200.0, 695.5, 30.0, 8.0),
        ]);
        assert_eq!(captured.owners.len(), 1, "an unpaired exponent remains supported");
        assert_eq!(captured.owners[0].base.text, base);
        assert_eq!(captured.owners[0].script.text, script);
    }
}

#[test]
fn should_keep_decimal_exponents_complete_or_leave_them_unassociated() {
    for scripts in [
        vec![span("2.58", 120.0, 704.5, 4.0, 8.0)],
        vec![
            span("2", 120.0, 704.5, 0.25, 8.0),
            span(".", 120.25, 704.5, 0.25, 8.0),
            span("58", 120.5, 704.5, 0.5, 8.0),
        ],
    ] {
        let original: String = scripts.iter().map(|script| script.text.as_str()).collect();
        let mut spans = vec![span("10", 100.0, 700.0, 20.0, 12.0)];
        spans.extend(scripts);
        let captured = page(spans);
        let associated: String = captured.owners.iter().map(|owner| owner.script.text.as_str()).collect();
        assert!(
            associated.is_empty() || associated == original,
            "accept the entire decimal or none"
        );
        assert_eq!(
            captured
                .segments
                .iter()
                .skip(1)
                .map(|s| s.text.as_str())
                .collect::<String>(),
            "2.58"
        );
    }
}

#[test]
fn should_reject_decimal_cohort_retries_from_either_source_order() {
    for order in [[0, 1, 2], [2, 1, 0]] {
        let scripts = [
            span("2", 120.0, 704.5, 0.25, 8.0),
            span(".", 120.25, 704.500_06, 0.25, 8.0),
            span("58", 120.5, 704.5, 0.5, 8.0),
        ];
        let mut spans = vec![span("10", 100.0, 700.0, 20.0, 12.0)];
        spans.extend(order.map(|index| scripts[index].clone()));
        let captured = page(spans);
        assert_eq!(
            captured.owners.len(),
            0,
            "neither end of an incomplete cohort can retry"
        );
        assert_eq!(captured.segments.len(), 4, "every source record must remain available");
    }
}

#[test]
fn should_reject_overlapping_unclaimed_punctuation_with_a_different_font_or_role() {
    for size in [8.0, 9.0] {
        let mut point = span(".", 121.0, 704.500_06, 1.0, size);
        point.mcid = Some(7);
        let captured = NativePageSegments::from_final_spans(
            vec![
                span("10", 100.0, 700.0, 20.0, 12.0),
                span("258", 120.0, 704.5, 4.0, 8.0),
                point,
            ],
            &HashMap::from([(7, Some(2))]),
            ArtifactRetention::default(),
        );
        assert_eq!(captured.segments[2].assigned_role, Some(2));
        assert_eq!(
            captured.owners.len(),
            0,
            "a different font or role cannot hide the point"
        );
        assert_eq!(captured.segments.len(), 3);
    }
}

fn record_actual_ambiguous_native_owner_context(output: &std::path::Path) {
    use sha2::{Digest, Sha256};
    let root = std::env::var_os("XBERG_SCRIPT_RETENTION_FIXTURE_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents"));
    std::fs::create_dir_all(output).expect("owner receipt directory");
    for (name, hash) in [
        (
            "arxiv-2405.00569v2-p9.pdf",
            "92339e619eb9397ffe4550f1b1342cafe7b2b70f90ba13e8b07b048d8216ae64",
        ),
        (
            "gutenberg-36670-p169.pdf",
            "70ae20eae453381732868eb65ef868bea7bbd3c36e2774401ccb52e2b1539c0e",
        ),
        (
            "gutenberg-38769-p500.pdf",
            "950d23bb5d8f1c47c6a8cca4e23d2230f883a12b4dbf5cf12793f1f9c1512a4b",
        ),
        (
            "ntrs-20040081236-p13.pdf",
            "71cd7420f93701108312f7b8bd1ba0b1c55665386e1e4051ae2a05782e639308",
        ),
    ] {
        let bytes = std::fs::read(root.join("pdf/regression_pages").join(name)).expect("mandatory ambiguity fixture");
        assert_eq!(hex::encode(Sha256::digest(&bytes)), hash);
        let doc = crate::pdf::native::NativeDocument::open_bytes(&bytes).expect("native source");
        let (pages, used_tree) =
            extract_all_segment_carriers(&doc, ArtifactRetention::default(), None).expect("actual native carriers");
        assert_eq!(pages.len(), 1);
        assert!(!pages[0].segments.is_empty(), "the actual final spans must be present");
        let neighbors =
            super::super::extract_final_spans_from_page(&doc, 0, ScriptGeometry::Preserve).expect("neighbor spans");
        let owners: Vec<_> = pages[0]
            .owners
            .iter()
            .map(|owner| {
                serde_json::json!({
                    "base_final_span_ordinal":owner.base_ordinal,
                    "script_final_span_ordinal":owner.script_ordinal,
                    "base_snapshot":owner.base_source.as_ref(),
                    "script_snapshot":owner.script_source.as_ref(),
                })
            })
            .collect();
        let record = serde_json::json!({
            "fixture":name,"sha256":hash,"used_structure_tree":used_tree,
            "capture_path":"extract_all_segment_carriers; exact final-span snapshots, not original native IDs",
            "owners":owners,"independently_reextracted_final_spans":neighbors,
            "neighbor_read_limitation":"A second final-span read supplies context; its ordinal is not asserted to be the first extraction's original native identity."
        });
        std::fs::write(
            output.join(format!("{name}.owner-context.json")),
            serde_json::to_vec_pretty(&record).expect("serialize owner context"),
        )
        .expect("write owner context");
    }
}

fn bracket_pair(base_text: &str, script_text: &str) -> Vec<TextSpan> {
    let mut base = span(base_text, 100.0, 700.0, 10.0, 12.0);
    base.sequence = 30;
    base.provenance = Some(MappingProvenance::ToUnicode);
    let mut script = span(script_text, 110.5, 704.5, 4.0, 8.0);
    script.sequence = 31;
    script.provenance = base.provenance;
    vec![base, script]
}

#[test]
fn should_attach_a_raised_suffix_to_a_closing_bracket_base() {
    for (base, script) in [(")", "2"), ("]", "2"), ("(x + 3y)", "2")] {
        assert_eq!(page(bracket_pair(base, script)).owners.len(), 1, "{base}{script}");
    }
}

#[test]
fn should_not_attach_a_raised_mark_to_an_opening_bracket_or_bare_symbol() {
    for base in ["(", "[", "−", "="] {
        assert!(page(bracket_pair(base, "1")).owners.is_empty(), "{base}");
    }
}

#[test]
fn should_attach_a_raised_suffix_to_a_parenthesized_label_as_before() {
    assert_eq!(page(bracket_pair("(1)", "2")).owners.len(), 1);
}

#[test]
fn should_attach_a_numeric_exponent_with_a_closing_bracket_edge_overlap() {
    for base in [")", "]", "(3b − 5c)"] {
        let mut spans = bracket_pair(base, "2");
        spans[1].bbox.x = 109.983;
        assert_eq!(page(spans.clone()).owners.len(), 1, "{base}");
        spans[1].sequence += 1;
        assert!(page(spans).owners.is_empty(), "{base}");
    }
    let mut spans = bracket_pair("(", "2");
    spans[1].bbox.x = 109.983;
    assert!(page(spans).owners.is_empty());
}

/// An untagged Helvetica PDF of `pages` pages, each with prose lines and a raised `2` after `mc`.
fn raised_mark_pages_pdf(pages: usize) -> Vec<u8> {
    let font_object = 3 + 2 * pages;
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {pages} >>",
            (0..pages)
                .map(|page| format!("{} 0 R", 3 + 2 * page))
                .collect::<Vec<_>>()
                .join(" ")
        ),
    ];
    for page in 0..pages {
        let mut stream = String::new();
        for line in 0..5 {
            let y = 720.0 - line as f32 * 16.0;
            stream.push_str(&format!(
                "BT /F1 12 Tf 72 {y:.1} Td (Page {page} line {line} of prose) Tj ET\n"
            ));
        }
        stream.push_str("BT /F1 12 Tf 72 600 Td (E = mc) Tj ET\nBT /F1 8 Tf 110 604 Td (2) Tj ET\n");
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
             /Resources << /Font << /F1 {font_object} 0 R >> >> >>",
            4 + 2 * page
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()));
    }
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string());
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

#[test]
fn should_read_every_page_as_a_page_by_page_loop_does() {
    const PAGES: usize = 12;
    let bytes = raised_mark_pages_pdf(PAGES);
    let doc = crate::pdf::native::NativeDocument::open_bytes(&bytes).expect("fixture must parse");
    let (pages, used_tree) = extract_all_segment_carriers(&doc, ArtifactRetention::default(), None).expect("carriers");
    assert!(!used_tree);
    assert_eq!(pages.len(), PAGES);
    assert!(
        pages.iter().all(|page| !page.segments.is_empty()),
        "every page must carry text"
    );

    let sequential_doc = crate::pdf::native::NativeDocument::open_bytes(&bytes).expect("fixture must parse");
    let sequential: Vec<_> = (0..PAGES)
        .map(|page| {
            extract_page(
                &sequential_doc,
                page,
                &HashMap::new(),
                ArtifactRetention::default(),
                ScriptGeometry::Preserve,
            )
            .expect("page")
        })
        .collect();
    assert_eq!(format!("{pages:?}"), format!("{sequential:?}"));
}

#[test]
fn segment_key_borrowed_comparisons_agree_with_owned_key_equality() {
    let base = SegmentData {
        vertical_writing: false,
        text: "2".to_owned(),
        x: 100.0,
        y: 700.0,
        width: 4.0,
        height: 8.0,
        font_size: 8.0,
        baseline_y: 704.5,
        rotation_degrees: 0.0,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    };
    let variants: Vec<SegmentData> = vec![
        base.clone(),
        base.clone(),
        SegmentData {
            text: "3".to_owned(),
            ..base.clone()
        },
        SegmentData {
            text: "2 ".to_owned(),
            ..base.clone()
        },
        SegmentData {
            x: f32::from_bits(base.x.to_bits() + 1),
            ..base.clone()
        },
        SegmentData {
            baseline_y: 704.6,
            ..base.clone()
        },
        SegmentData {
            rotation_degrees: f32::from_bits(1),
            ..base.clone()
        },
        SegmentData {
            is_bold: true,
            ..base.clone()
        },
        SegmentData {
            is_italic: true,
            ..base.clone()
        },
        SegmentData {
            is_monospace: true,
            ..base.clone()
        },
        SegmentData {
            assigned_role: Some(1),
            ..base.clone()
        },
    ];
    let mut equal_pairs = 0;
    for (i, a) in variants.iter().enumerate() {
        for (j, b) in variants.iter().enumerate() {
            let expected = SegmentKey::from(a) == SegmentKey::from(b);
            assert_eq!(SegmentKey::from(a).matches(b), expected, "matches {i} {j}");
            assert_eq!(SegmentKey::same_segment(a, b), expected, "same_segment {i} {j}");
            let keyed = std::collections::HashSet::from([SegmentKey::from(a)]);
            let found = keyed.contains(b as &dyn super::SegmentIdentity);
            assert_eq!(found, expected, "set lookup {i} {j}");
            let key = SegmentKey::from(a);
            let borrowed = std::collections::HashSet::from([&key]);
            let found = borrowed.contains(b as &dyn super::SegmentIdentity);
            assert_eq!(found, expected, "borrowed set lookup {i} {j}");
            equal_pairs += usize::from(expected);
        }
    }
    assert_eq!(
        equal_pairs,
        variants.len() + 2,
        "diagonal plus the duplicate pair in both orders"
    );
}

#[test]
fn follows_requires_the_exact_next_script_after_the_exact_base_or_a_run_member() {
    let captured = page(vec![
        span("Author", 100.0, 700.0, 40.0, 12.0),
        span("1", 140.0, 704.5, 4.0, 8.0),
        span(",", 144.0, 704.5, 2.0, 8.0),
        span("2", 146.0, 704.5, 4.0, 8.0),
    ]);
    let [author, one, comma, two] = [0, 1, 2, 3].map(|index| captured.segments[index].clone());
    let owner = captured
        .owners
        .iter()
        .find(|owner| owner.script_ordinal == 3)
        .expect("owner of the last script");
    let run: Vec<_> = owner.run_members().iter().map(|key| key.text.as_str()).collect();
    assert_eq!(run, ["1", ",", "2"], "the run holds every script of the group");

    assert!(owner.follows(&author, &two), "the base itself");
    assert!(owner.follows(&one, &two), "the first run member alone");
    assert!(owner.follows(&comma, &two), "the second run member alone");

    let restyled = |segment: &SegmentData| SegmentData {
        is_bold: true,
        ..segment.clone()
    };
    assert!(!owner.follows(&restyled(&author), &two), "base text with another style");
    assert!(
        !owner.follows(&restyled(&one), &two),
        "run member text with another style"
    );
    assert!(
        !owner.follows(&author, &restyled(&two)),
        "script text with another style"
    );
    let shifted = SegmentData {
        x: author.x + 1.0,
        ..author.clone()
    };
    assert!(!owner.follows(&shifted, &two), "base text at another position");
}

/// The structure pass reads its segments here, not through `project_final_spans`, so the untagged
/// diagonal watermark must be dropped on this path too.
#[test]
fn carrier_segments_drop_a_large_diagonal_watermark() {
    let mut watermark = span("SYNTHETIC - NOT A REAL BANK STATEMENT", 64.0, 187.0, 600.0, 30.0);
    watermark.rotation_degrees = 45.0;
    let spans = vec![
        span("Narration", 36.0, 766.0, 36.0, 8.0),
        span("ATM WDL 62144121", 36.0, 748.0, 75.0, 8.0),
        span("CARD PAYMENT PALM MART LAGOS NG", 36.0, 730.0, 140.0, 8.0),
        watermark,
    ];
    let texts = |segments: &[SegmentData]| segments.iter().map(|segment| segment.text.clone()).collect::<Vec<_>>();

    assert_eq!(
        texts(&page(spans.clone()).segments),
        ["Narration", "ATM WDL 62144121", "CARD PAYMENT PALM MART LAGOS NG"]
    );

    let kept = NativePageSegments::from_final_spans(
        spans,
        &HashMap::new(),
        ArtifactRetention::from_content_filter(Some(&crate::core::config::ContentFilterConfig {
            include_watermarks: true,
            ..Default::default()
        })),
    );
    assert_eq!(kept.segments.len(), 4);
}

fn surviving_scripts(captured: &NativePageSegments, segments: &[SegmentData]) -> Vec<String> {
    let mut scripts: Vec<_> = ScriptOwner::surviving(&captured.owners, segments)
        .into_iter()
        .map(|owner| owner.script.text.clone())
        .collect();
    scripts.sort();
    scripts
}

fn repeated(segments: &[SegmentData], index: usize) -> Vec<SegmentData> {
    let mut inventory = segments.to_vec();
    inventory.push(segments[index].clone());
    inventory
}

#[test]
fn should_drop_an_owner_whose_base_or_run_segment_occurs_twice() {
    let captured = page(vec![
        span("Author", 100.0, 700.0, 40.0, 12.0),
        span("1", 140.0, 704.5, 4.0, 8.0),
        span(",", 144.0, 704.5, 2.0, 8.0),
        span("2", 146.0, 704.5, 4.0, 8.0),
    ]);
    let segments = &captured.segments;
    assert_eq!(surviving_scripts(&captured, segments), [",", "1", "2"]);

    for (index, case) in [(0, "base"), (1, "first run member"), (3, "last run member")] {
        let survivors = surviving_scripts(&captured, &repeated(segments, index));
        assert!(survivors.is_empty(), "repeated {case}: {survivors:?}");
    }
}

#[test]
fn should_drop_a_literal_prime_owner_whose_right_operand_occurs_twice() {
    let spans = [
        ("RP", 100.0, 700.0, 20.0, 12.0, 11),
        ("′", 121.0, 704.5, 2.0, 8.0, 12),
        (")", 124.0, 700.0, 4.0, 12.0, 13),
    ]
    .map(|(text, x, y, width, size, sequence)| TextSpan {
        sequence,
        provenance: Some(MappingProvenance::ToUnicode),
        ..span(text, x, y, width, size)
    });
    let captured = page(spans.to_vec());
    assert!(captured.has_literal_primes());
    assert_eq!(surviving_scripts(&captured, &captured.segments), ["′"]);

    let survivors = surviving_scripts(&captured, &repeated(&captured.segments, 2));
    assert!(survivors.is_empty(), "{survivors:?}");
}

#[test]
fn should_read_each_prose_row_back_by_the_key_of_its_segment() {
    let mut captured = page(vec![
        span("first", 100.0, 700.0, 30.0, 12.0),
        span("second", 200.0, 700.0, 40.0, 12.0),
        span("third", 100.0, 680.0, 30.0, 12.0),
    ]);
    // A role makes a key that loses it match no segment.
    for segment in &mut captured.segments {
        segment.assigned_role = Some(2);
    }
    let [first, second, third] = [0, 1, 2].map(|index| captured.segments[index].clone());
    captured.prose_rows = vec![
        vec![SegmentKey::from(&first), SegmentKey::from(&second)],
        vec![SegmentKey::from(&third)],
    ];

    let rows = captured
        .surviving_prose_rows(&[third, first, second])
        .expect("every key has its segment");
    let texts: Vec<Vec<&str>> = rows
        .iter()
        .map(|row| row.iter().map(|segment| segment.text.as_str()).collect())
        .collect();
    assert_eq!(texts, [vec!["first", "second"], vec!["third"]]);
}
