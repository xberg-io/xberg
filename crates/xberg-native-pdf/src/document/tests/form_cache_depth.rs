use super::super::PdfDocument;
use super::pdf_fixtures::build_catalog_test_pdf;

#[test]
fn reversed_scopes_do_not_cache_forms_with_depth_dependent_repairs() {
    let page = |contents| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] \
             /Contents {contents} 0 R /Resources << /XObject << /Shared 7 0 R >> >> >>"
        )
    };
    let deep = format!("{} /Shared Do {}", "/ReversedChars BMC ".repeat(32), "EMC ".repeat(32));
    let form = "/ReversedChars BMC BT /F1 12 Tf 40 700 Td (CacheSentinel) Tj ET EMC";
    let deep_stream = stream("", &deep);
    let shallow_stream = stream("", "/Shared Do");
    let form_stream = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 600 800] /Resources << /Font << /F1 8 0 R >> >>",
        form,
    );
    let pdf = build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        &[
            (3, page(5).as_bytes()),
            (4, page(6).as_bytes()),
            (5, &deep_stream),
            (6, &shallow_stream),
            (7, &form_stream),
            (
                8,
                b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
            ),
        ],
    );
    let document = PdfDocument::from_bytes(pdf.clone()).unwrap();
    assert_eq!(raw_span_text(&document, 0), "CacheSentinel");
    assert_eq!(document.xobject_spans_cache.lock().unwrap().len(), 0);
    let fresh = PdfDocument::from_bytes(pdf).unwrap();
    assert_eq!(raw_span_text(&document, 1), raw_span_text(&fresh, 1));
    assert_eq!(document.xobject_spans_cache.lock().unwrap().len(), 1);
}

const ANCESTOR_TEXT: &str = "AncestorSentinel";
const PARTIAL_TEXT: &str = "PartialSentinel";

/// Forms read inside one another by default: a chain from form 0 ends one short of the leaf.
fn depth_limit() -> usize {
    crate::ResourceLimits::default().max_form_depth as usize
}

fn stream(dictionary: &str, content: &str) -> Vec<u8> {
    format!(
        "<< {dictionary} /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    )
    .into_bytes()
}

fn leaf_content() -> String {
    (0..20)
        .map(|line| format!("BT /F1 12 Tf 40 {} Td (LeafSentinel{line}) Tj ET\n", 600 - 16 * line))
        .collect()
}

fn nested_form_pdf(roots: &[usize]) -> Vec<u8> {
    nested_form_pdf_with_leaf(roots, &leaf_content())
}

fn nested_form_pdf_with_leaf(roots: &[usize], leaf: &str) -> Vec<u8> {
    let font = 3 + roots.len() as u32;
    let content_start = font + 1;
    let form_start = content_start + roots.len() as u32;
    let kids: String = (3..font).map(|page| format!("{page} 0 R ")).collect();
    let pages = format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", roots.len());
    let mut objects = vec![(font, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec())];
    for (page, root) in roots.iter().enumerate() {
        let content = content_start + page as u32;
        let form = form_start + *root as u32;
        objects.push((
            3 + page as u32,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents {content} 0 R \
             /Resources << /XObject << /Root {form} 0 R >> >> >>"
            )
            .into_bytes(),
        ));
        objects.push((content, stream("", "/Root Do")));
    }
    let leaf_index = depth_limit();
    for index in 0..=leaf_index {
        let next = form_start + index as u32 + 1;
        let mut resources = format!("/Font << /F1 {font} 0 R >>");
        if index < leaf_index {
            resources.push_str(&format!(" /XObject << /Next {next} 0 R >>"));
        }
        let dictionary = format!("/Type /XObject /Subtype /Form /BBox [0 0 600 800] /Resources << {resources} >>");
        let content = match index {
            0 => format!("BT /F1 12 Tf 40 760 Td ({ANCESTOR_TEXT}) Tj ET /Next Do"),
            _ if index + 1 == leaf_index => format!("BT /F1 12 Tf 40 700 Td ({PARTIAL_TEXT}) Tj ET /Next Do"),
            _ if index == leaf_index => leaf.to_string(),
            _ => "/Next Do".to_string(),
        };
        objects.push((form_start + index as u32, stream(&dictionary, &content)));
    }
    let borrowed: Vec<_> = objects
        .iter()
        .map(|(number, bytes)| (*number, bytes.as_slice()))
        .collect();
    build_catalog_test_pdf(b"<< /Type /Catalog /Pages 2 0 R >>", pages.as_bytes(), &borrowed)
}

fn raw_span_text(document: &PdfDocument, page: usize) -> String {
    document.clear_completed_span_caches();
    document
        .extract_spans_raw(page)
        .expect("extract nested forms")
        .into_iter()
        .map(|span| span.text)
        .collect()
}

fn public_text(document: &PdfDocument, page: usize, mode: &str) -> String {
    document.clear_completed_span_caches();
    let text = match mode {
        "spans" => document
            .extract_spans(page)
            .expect("extract public spans")
            .into_iter()
            .map(|span| span.text)
            .collect(),
        "text" => document.extract_text(page).expect("extract public text"),
        "config" => document
            .extract_spans_with_config(page, Default::default())
            .expect("extract configured spans")
            .into_iter()
            .map(|span| span.text)
            .collect(),
        "words" => document
            .extract_words_with_thresholds(page, None, None)
            .expect("extract public words")
            .into_iter()
            .map(|word| word.text)
            .collect(),
        _ => unreachable!(),
    };
    text.split_whitespace().collect()
}

fn root_form_is_cached(document: &PdfDocument, page_index: usize) -> bool {
    let page = document.get_page(page_index).expect("load actual page");
    let root = page.as_dict().unwrap()["Resources"].as_dict().unwrap()["XObject"]
        .as_dict()
        .unwrap()["Root"]
        .as_reference()
        .unwrap();
    let (llx, lly, urx, ury) = document.get_page_media_box(page_index).unwrap();
    let area = ((urx - llx) * (ury - lly)).abs();
    let identity = crate::extractors::TextExtractor::quantize_ctm(crate::content::Matrix::identity());
    let key = (root, identity, Some(area.to_bits()));
    document.xobject_spans_cache.lock().unwrap().get(&key).is_some()
}

fn complete_text() -> String {
    format!(
        "{PARTIAL_TEXT}{}",
        (0..20).map(|line| format!("LeafSentinel{line}")).collect::<String>()
    )
}

#[test]
fn depth_truncated_forms_preserve_partial_text_without_caching_ancestors() {
    let pdf = nested_form_pdf(&[0, depth_limit() - 1, depth_limit() - 2]);
    let document = PdfDocument::from_bytes(pdf.clone()).expect("open depth truncation regression");
    assert_eq!(document.page_count().unwrap(), 3);
    assert_eq!(raw_span_text(&document, 0), format!("{ANCESTOR_TEXT}{PARTIAL_TEXT}"));
    assert_eq!(document.xobject_spans_cache.lock().unwrap().len(), 0);
    for page in [1, 2] {
        let fresh = PdfDocument::from_bytes(pdf.clone()).expect("open fresh shallow control");
        assert_eq!(raw_span_text(&fresh, page), complete_text());
        assert_eq!(raw_span_text(&document, page), complete_text(), "shallow page {page}");
    }
    let chars: String = document
        .extract_chars(1)
        .expect("extract uncached character control")
        .into_iter()
        .map(|character| character.char)
        .collect();
    assert_eq!(chars, complete_text());
}

#[test]
fn complete_cached_forms_cannot_bypass_a_deeper_callers_depth_limit() {
    let pdf = nested_form_pdf(&[0, depth_limit() - 1, depth_limit() - 2]);
    for order in [[1, 0, 2], [1, 2, 0], [2, 1, 0], [0, 2, 1]] {
        let document = PdfDocument::from_bytes(pdf.clone()).expect("open cache order regression");
        for page in order.into_iter().chain(order) {
            let expected = if page == 0 {
                format!("{ANCESTOR_TEXT}{PARTIAL_TEXT}")
            } else {
                complete_text()
            };
            assert_eq!(raw_span_text(&document, page), expected, "page {page}, order {order:?}");
        }
        assert_eq!(document.xobject_spans_cache.lock().unwrap().len(), 3);
    }
}

#[test]
fn complete_nested_form_cache_reuses_spans_at_compatible_depths() {
    let document = PdfDocument::from_bytes(nested_form_pdf(&[depth_limit() - 1, depth_limit() - 2]))
        .expect("open nested reuse control");
    assert_eq!(raw_span_text(&document, 0), complete_text());
    assert_eq!(document.xobject_spans_cache.lock().unwrap().len(), 2);
    document.xobject_stream_cache.lock().unwrap().clear();
    assert_eq!(raw_span_text(&document, 1), complete_text());
    assert_eq!(document.xobject_spans_cache.lock().unwrap().len(), 3);
    assert_eq!(document.xobject_stream_cache.lock().unwrap().len(), 1);
    document.xobject_stream_cache.lock().unwrap().clear();
    for page in [0, 1] {
        assert_eq!(raw_span_text(&document, page), complete_text());
        assert_eq!(document.xobject_stream_cache.lock().unwrap().len(), 0);
    }
}

/// Extraction releases text interpretation's decoded Form streams before table ruling. A later
/// read decodes them again and must find the text a document that kept them finds.
#[test]
fn released_form_streams_decode_again_to_the_same_text() {
    let pdf = nested_form_pdf(&[depth_limit() - 1, depth_limit() - 2]);
    let control = PdfDocument::from_bytes(pdf.clone()).expect("open control");
    let expected: Vec<String> = (0..2).map(|page| raw_span_text(&control, page)).collect();
    assert_eq!(expected[1], complete_text());

    let document = PdfDocument::from_bytes(pdf).expect("open released");
    assert_eq!(raw_span_text(&document, 0), expected[0]);
    assert!(!document.xobject_stream_cache.lock().unwrap().is_empty());
    document.release_form_stream_cache();
    assert!(document.xobject_stream_cache.lock().unwrap().is_empty());
    assert_eq!(
        document
            .xobject_stream_cache_bytes
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );

    assert_eq!(raw_span_text(&document, 1), expected[1]);
    assert_eq!(
        document.xobject_stream_cache.lock().unwrap().len(),
        1,
        "page 1 decodes its uncached Form again"
    );
    assert_eq!(raw_span_text(&document, 0), expected[0]);
}

#[test]
fn complete_empty_nested_form_results_remain_cacheable() {
    let pdf = nested_form_pdf_with_leaf(&[depth_limit(), depth_limit() - 1], "BT /F1 12 Tf 40 600 Td () Tj ET");
    let document = PdfDocument::from_bytes(pdf).expect("open complete empty form control");
    assert_eq!(raw_span_text(&document, 0), "");
    assert_eq!(document.xobject_spans_cache.lock().unwrap().len(), 1);
    document.xobject_stream_cache.lock().unwrap().clear();
    assert_eq!(raw_span_text(&document, 1), PARTIAL_TEXT);
    assert_eq!(document.xobject_spans_cache.lock().unwrap().len(), 2);
    assert_eq!(document.xobject_stream_cache.lock().unwrap().len(), 1);
    document.xobject_stream_cache.lock().unwrap().clear();
    for (page, expected) in [(0, ""), (1, PARTIAL_TEXT)] {
        assert_eq!(raw_span_text(&document, page), expected);
        assert_eq!(document.xobject_stream_cache.lock().unwrap().len(), 0);
    }
}

#[test]
fn exact_depth_limit_forms_are_cacheable_but_one_extra_ancestor_still_truncates() {
    let document = PdfDocument::from_bytes(nested_form_pdf(&[1, 0])).expect("open depth boundary control");
    assert_eq!(raw_span_text(&document, 0), complete_text());
    assert_eq!(document.xobject_spans_cache.lock().unwrap().len(), depth_limit());
    assert_eq!(raw_span_text(&document, 1), format!("{ANCESTOR_TEXT}{PARTIAL_TEXT}"));
    assert_eq!(document.xobject_spans_cache.lock().unwrap().len(), depth_limit());
    document.xobject_stream_cache.lock().unwrap().clear();
    assert_eq!(raw_span_text(&document, 0), complete_text());
    assert_eq!(document.xobject_stream_cache.lock().unwrap().len(), 0);
}

#[test]
fn text_config_and_word_reads_cannot_cache_depth_truncated_form_spans() {
    let pdf = nested_form_pdf(&[0, depth_limit() - 1]);
    for mode in ["spans", "text", "config", "words"] {
        let document = PdfDocument::from_bytes(pdf.clone()).expect("open alternate API regression");
        let expected = [format!("{ANCESTOR_TEXT}{PARTIAL_TEXT}"), complete_text()];
        for (page, text) in expected.iter().enumerate() {
            let fresh = PdfDocument::from_bytes(pdf.clone()).expect("open fresh public API control");
            assert_eq!(public_text(&fresh, page, mode), *text, "fresh page {page}, mode {mode}");
        }
        for page in [0, 1, 0, 1] {
            assert_eq!(
                public_text(&document, page, mode),
                expected[page],
                "warmed page {page}, mode {mode}"
            );
        }
        assert!(!root_form_is_cached(&document, 0), "truncated root, mode {mode}");
    }
}

fn placed_form_budget_pdf() -> Vec<u8> {
    let placements: String = (0..500)
        .map(|index| format!("q 1 0 0 1 {} {} cm /Root Do Q\n", 28 * (index % 20), 28 * (index / 20)))
        .collect();
    let probe = format!("BT /F1 12 Tf 20 760 Td (Prefix) Tj ET\n{placements}/Tail Do");
    let page = |content| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents {content} 0 R \
            /Resources << /Font << /F1 7 0 R >> /XObject << /Root 8 0 R /Tail 9 0 R >> >> >>"
        )
    };
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 600 800] /Resources << /Font << /F1 7 0 R >> >>";
    build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        &[
            (3, page(5).as_bytes()),
            (4, page(6).as_bytes()),
            (5, &stream("", &placements)),
            (6, &stream("", &probe)),
            (7, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"),
            (
                8,
                &stream(
                    form,
                    "BT /F1 12 Tf 4 16 Td [(A)] TJ /F1 8 Tf 8 4 Td [(B)] TJ ET \
                     BT /F1 12 Tf 4 4 Td [(C)] TJ ET",
                ),
            ),
            (9, &stream(form, "BT /F1 12 Tf 20 740 Td (BudgetTail) Tj ET")),
        ],
    )
}

#[test]
fn warm_form_spans_keep_script_sequence_gaps_without_spending_decode_budget() {
    let pdf = placed_form_budget_pdf();
    let extract = |document: &PdfDocument| {
        document
            .extract_page_text_with_script_geometry(1, super::super::ReadingOrder::TopToBottom)
            .expect("extract script geometry")
            .spans
    };
    // Each walk is charged 4 KiB, so the 500 placements spend the whole content budget. ~keep
    let limits = crate::ResourceLimits::default().with_max_form_content_bytes(500 * 4_096);
    let open = |pdf: Vec<u8>| PdfDocument::from_bytes_with_limits(pdf, limits.clone());
    let cold = open(pdf.clone()).expect("open cold control");
    let cold_spans = extract(&cold);
    assert!(cold_spans.iter().any(|span| span.text == "C"));
    assert!(!cold_spans.iter().any(|span| span.text == "BudgetTail"));

    let warm = open(pdf).expect("open cache replay regression");
    assert!(!raw_span_text(&warm, 0).is_empty());
    assert_eq!(warm.xobject_spans_cache.lock().unwrap().len(), 500);
    warm.xobject_stream_cache.lock().unwrap().clear();
    let mut spans = extract(&warm);
    assert!(spans.iter().any(|span| span.text == "BudgetTail"));
    assert_eq!(warm.xobject_stream_cache.lock().unwrap().len(), 1);

    spans.sort_unstable_by_key(|span| span.sequence);
    assert!(spans.windows(2).all(|pair| pair[0].sequence < pair[1].sequence));
    let [prefix, a, b, c, next_a, ..] = spans.as_slice() else {
        panic!("expected source spans from the caller and two Form placements");
    };
    assert_eq!(
        (
            prefix.text.as_str(),
            a.text.as_str(),
            b.text.as_str(),
            c.text.as_str(),
            next_a.text.as_str()
        ),
        ("Prefix", "A", "B", "C", "A")
    );
    assert!(a.sequence > prefix.sequence + 1);
    assert_eq!(b.sequence, a.sequence + 1);
    assert!(c.sequence > b.sequence + 1);
    assert!(next_a.sequence > c.sequence + 1);
}

fn clipped_nested_form_pdf(probe: &str, child_invocation: &str) -> Vec<u8> {
    let page = |content| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents {content} 0 R \
             /Resources << /XObject << /ParentForm 8 0 R /ChildForm 9 0 R >> >> >>"
        )
    };
    let parent = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
         /Resources << /Font << /F1 7 0 R >> /XObject << /ChildForm 9 0 R >> >>",
        &format!("BT /F1 12 Tf 20 60 Td (ParentPaint) Tj ET {child_invocation}"),
    );
    let child = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 600 800] /Resources << /Font << /F1 7 0 R >> >>",
        "BT /F1 12 Tf 20 220 Td (ChildPaint) Tj ET",
    );
    build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        &[
            (3, page(5).as_bytes()),
            (4, page(6).as_bytes()),
            (5, &stream("", "/ParentForm Do")),
            (6, &stream("", probe)),
            (7, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"),
            (8, &parent),
            (9, &child),
        ],
    )
}

#[test]
fn cached_parent_reserves_clipped_child_placement_without_suppressing_translations() {
    let pdf = clipped_nested_form_pdf(
        "/ParentForm Do /ChildForm Do q 1 0 0 1 160 0 cm /ChildForm Do Q",
        "/ChildForm Do",
    );
    let cold = PdfDocument::from_bytes(pdf.clone()).expect("open cold placement control");
    assert_eq!(raw_span_text(&cold, 1), "ChildPaintParentPaint");

    let warm = PdfDocument::from_bytes(pdf).expect("open warm placement control");
    assert_eq!(raw_span_text(&warm, 0), "ParentPaint");
    assert_eq!(warm.xobject_spans_cache.lock().unwrap().len(), 2);
    warm.xobject_stream_cache.lock().unwrap().clear();
    assert_eq!(raw_span_text(&warm, 1), "ChildPaintParentPaint");
    assert_eq!(warm.xobject_stream_cache.lock().unwrap().len(), 1);
}

#[test]
fn cached_parent_walks_again_when_direct_child_has_already_painted() {
    let pdf = clipped_nested_form_pdf("/ChildForm Do /ParentForm Do", "/ChildForm Do");
    let cold = PdfDocument::from_bytes(pdf.clone()).expect("open cold placement control");
    assert_eq!(raw_span_text(&cold, 1), "ChildPaintParentPaint");

    let warm = PdfDocument::from_bytes(pdf).expect("open warm placement control");
    assert_eq!(raw_span_text(&warm, 0), "ParentPaint");
    assert_eq!(warm.xobject_spans_cache.lock().unwrap().len(), 2);
    warm.xobject_stream_cache.lock().unwrap().clear();
    assert_eq!(raw_span_text(&warm, 1), "ChildPaintParentPaint");
    assert!(
        warm.xobject_stream_cache
            .lock()
            .unwrap()
            .get(&crate::object::ObjectRef::new(8, 0))
            .is_some(),
        "the parent must walk again when its child placement already exists"
    );
}

#[test]
fn cached_parent_uses_exact_caller_transform_for_rounded_child_placements() {
    let parent = "q 1 0 0 1 0.0004 0 cm /ParentForm Do Q";
    let nested_child = "q 1 0 0 1 0.0004 0 cm /ChildForm Do Q";
    let direct_child = "q 1 0 0 1 0.0008 0 cm /ChildForm Do Q";

    for (probe, expected) in [
        (format!("{parent} {direct_child}"), "ParentPaint"),
        (format!("{direct_child} {parent}"), "ChildPaintParentPaint"),
    ] {
        let pdf = clipped_nested_form_pdf(&probe, nested_child);
        let cold = PdfDocument::from_bytes(pdf.clone()).expect("open cold rounding control");
        assert_eq!(raw_span_text(&cold, 1), expected, "{probe}");

        let warm = PdfDocument::from_bytes(pdf).expect("open warm rounding control");
        assert_eq!(raw_span_text(&warm, 0), "ParentPaint");
        assert_eq!(warm.xobject_spans_cache.lock().unwrap().len(), 2);
        warm.xobject_stream_cache.lock().unwrap().clear();
        assert_eq!(raw_span_text(&warm, 1), expected, "{probe}");
        assert!(
            warm.xobject_stream_cache
                .lock()
                .unwrap()
                .get(&crate::object::ObjectRef::new(8, 0))
                .is_some(),
            "the parent must walk with the shifted caller transform: {probe}"
        );
    }
}

fn scaled_form_pdf(probe: &str) -> Vec<u8> {
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 600 800] /Matrix [10000 0 0 10000 0 0] \
         /Resources << /Font << /F1 5 0 R >> >>",
        "BT /F1 12 Tf 20 220 Td (ScaledPaint) Tj ET",
    );
    build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &[
            (
                3,
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R \
                  /Resources << /XObject << /Scaled 6 0 R >> >> >>",
            ),
            (4, &stream("", probe)),
            (5, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"),
            (6, &form),
        ],
    )
}

#[test]
fn small_scale_placements_of_one_form_keep_distinct_transforms() {
    let distinct = "q 0.0001 0 0 0.0001 0 0 cm /Scaled Do Q q 0.0003 0 0 0.0003 0 0 cm /Scaled Do Q";
    let document = PdfDocument::from_bytes(scaled_form_pdf(distinct)).expect("open small-scale placements");
    assert_eq!(raw_span_text(&document, 0), "ScaledPaintScaledPaint");

    let duplicate = "q 0.0001 0 0 0.0001 0 0 cm /Scaled Do Q q 0.0001 0 0 0.0001 0 0 cm /Scaled Do Q";
    let document = PdfDocument::from_bytes(scaled_form_pdf(duplicate)).expect("open duplicate placements");
    assert_eq!(raw_span_text(&document, 0), "ScaledPaint");
}

#[test]
fn ctm_key_absorbs_float_noise_at_sample_scales() {
    use crate::content::Matrix;
    use crate::extractors::TextExtractor;

    let key = |scale: f32| {
        TextExtractor::quantize_ctm(Matrix {
            a: scale,
            b: 0.0,
            c: 0.0,
            d: scale,
            e: 0.0,
            f: 0.0,
        })
    };
    for scale in [1.0f32, 0.1, 0.0001, 250.0] {
        assert_eq!(key(scale), key(scale * (1.0 + 4.0 * f32::EPSILON)), "{scale}");
        assert_eq!(key(scale), key(scale * (1.0 - 4.0 * f32::EPSILON)), "{scale}");
    }
    assert_ne!(key(0.0001), key(0.0003));
    assert_ne!(key(0.0123), key(0.0124));
    assert_ne!(key(10000.1), key(10000.3), "large scales keep the millipoint grid");
    assert_eq!(
        key(0.5),
        key(0.5001),
        "components of 100 millipoints or more keep the millipoint grid"
    );
    assert_ne!(key(0.0991), key(0.0992));
    assert_eq!(key(-1.0)[0], -key(1.0)[0]);
}

#[test]
fn ctm_key_survives_saturated_negative_components() {
    let huge = ctm_key(-1.0e30, 0.0, 1.0);
    assert_eq!(
        huge[0],
        i64::MIN,
        "a saturated component keys as the saturated millipoint value"
    );
    assert_eq!(ctm_key(f32::MIN, 0.0, 1.0)[0], i64::MIN);
}

fn ctm_key(a: f32, b: f32, d: f32) -> [i64; 6] {
    crate::extractors::TextExtractor::quantize_ctm(crate::content::Matrix {
        a,
        b,
        c: 0.0,
        d,
        e: 0.0,
        f: 0.0,
    })
}

#[test]
fn ctm_key_keeps_small_components_of_mixed_scale_matrices_apart() {
    assert_ne!(
        ctm_key(1.0e4, 0.0, 0.05),
        ctm_key(1.0e4, 0.0, 0.06),
        "the millipoint key told these placements apart"
    );
}

#[test]
fn ctm_key_folds_rotation_noise_into_zero() {
    assert_eq!(ctm_key(0.01, 1.0e-9, 0.01), ctm_key(0.01, 0.0, 0.01));
    assert_eq!(ctm_key(0.01, -1.0e-9, 0.01), ctm_key(0.01, 0.0, 0.01));
}

#[test]
fn cached_form_replays_only_its_marked_sequences_at_the_new_offset() {
    use super::super::{CachedFormSpans, FormDescendantPlacements};
    use crate::layout::TextSpan;
    use std::collections::HashMap;

    let spans = vec![
        TextSpan {
            sequence: 41,
            ..Default::default()
        },
        TextSpan {
            sequence: 42,
            ..Default::default()
        },
    ];
    let cached = CachedFormSpans::new(
        1,
        Some(spans),
        40..44,
        FormDescendantPlacements {
            caller_ctm_bits: [0; 6],
            placements: Vec::new(),
        },
        &Default::default(),
        &Default::default(),
    )
    .with_reversed_chars(&HashMap::from([(41, 41), (42, 41), (90, 90)]), 40);
    let mut next = 100;
    let replayed = cached.replay(&mut next);
    let mut marked = HashMap::new();
    cached.replay_reversed_chars(&mut marked, 100);
    assert_eq!(next, 104);
    assert_eq!(
        replayed.iter().map(|span| span.sequence).collect::<Vec<_>>(),
        [101, 102]
    );
    assert_eq!(marked, HashMap::from([(101, 101), (102, 101)]));
}
