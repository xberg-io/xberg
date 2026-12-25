use super::*;

/// Build a valid minimal single-page PDF as bytes.
///
/// Structure:
/// ```text
/// %PDF-1.4
/// 1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj
/// 2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj
/// 3 0 obj<</Type/Page/MediaBox[0 0 612 792]/Parent 2 0 R>>endobj
/// xref
/// 0 4
/// <free entry>
/// <obj 1 offset>
/// <obj 2 offset>
/// <obj 3 offset>
/// trailer<</Size 4/Root 1 0 R>>
/// startxref
/// <xref_offset>
/// %%EOF
/// ```
fn build_minimal_pdf() -> Vec<u8> {
    let mut buf = Vec::<u8>::new();

    let header = b"%PDF-1.4\n";
    buf.extend_from_slice(header);

    let obj1_offset = buf.len();
    buf.extend_from_slice(b"1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n");

    let obj2_offset = buf.len();
    buf.extend_from_slice(b"2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1>>\nendobj\n");

    let obj3_offset = buf.len();
    buf.extend_from_slice(b"3 0 obj\n<</Type /Page /MediaBox [0 0 612 792] /Parent 2 0 R>>\nendobj\n");

    let xref_offset = buf.len();

    buf.extend_from_slice(b"xref\n");
    buf.extend_from_slice(b"0 4\n");
    buf.extend_from_slice(b"0000000000 65535 f \n");
    buf.extend_from_slice(format!("{:010} 00000 n \n", obj1_offset).as_bytes());
    buf.extend_from_slice(format!("{:010} 00000 n \n", obj2_offset).as_bytes());
    buf.extend_from_slice(format!("{:010} 00000 n \n", obj3_offset).as_bytes());

    buf.extend_from_slice(b"trailer\n<</Size 4 /Root 1 0 R>>\n");

    buf.extend_from_slice(format!("startxref\n{}\n%%EOF\n", xref_offset).as_bytes());

    buf
}

/// Build a two-revision PDF: append an incremental update to `base` that adds
/// a trivial new object and sets `/Prev` in its trailer.
///
/// The incremental update structure:
/// ```text
/// 4 0 obj<</Update true>>endobj
/// xref
/// 4 1
/// <new obj offset>
/// trailer<</Size 5/Root 1 0 R/Prev <base_xref_offset>>>
/// startxref
/// <new xref offset>
/// %%EOF
/// ```
fn build_incremental_pdf(base: &[u8], base_xref_offset: usize) -> Vec<u8> {
    let mut buf = base.to_vec();

    let new_obj_offset = buf.len();
    buf.extend_from_slice(b"4 0 obj\n<</Update true>>\nendobj\n");

    let new_xref_offset = buf.len();

    buf.extend_from_slice(b"xref\n");
    buf.extend_from_slice(b"4 1\n");
    buf.extend_from_slice(format!("{:010} 00000 n \n", new_obj_offset).as_bytes());

    buf.extend_from_slice(format!("trailer\n<</Size 5 /Root 1 0 R /Prev {}>>\n", base_xref_offset).as_bytes());

    buf.extend_from_slice(format!("startxref\n{}\n%%EOF\n", new_xref_offset).as_bytes());

    buf
}

/// Parse the xref offset from `startxref\n<N>\n%%EOF` at end of `bytes`.
fn parse_last_startxref(bytes: &[u8]) -> usize {
    let len = bytes.len();
    let window = &bytes[len.saturating_sub(256)..];
    let sx = find_last_subsequence(window, b"startxref").expect("no startxref");
    let after = sx + b"startxref".len();
    parse_decimal_value(trim_leading_whitespace(&window[after..])).expect("no offset")
}

#[test]
fn should_find_subsequence_at_start() {
    assert_eq!(find_subsequence(b"hello world", b"hello"), Some(0));
}

#[test]
fn should_find_subsequence_in_middle() {
    assert_eq!(find_subsequence(b"hello world", b"world"), Some(6));
}

#[test]
fn should_return_none_when_subsequence_absent() {
    assert_eq!(find_subsequence(b"hello", b"xyz"), None);
}

#[test]
fn should_find_last_subsequence() {
    assert_eq!(find_last_subsequence(b"abcabc", b"abc"), Some(3));
}

#[test]
fn should_parse_decimal_value_with_leading_whitespace() {
    assert_eq!(parse_decimal_value(b"  42 rest"), Some(42));
}

#[test]
fn should_parse_decimal_value_returns_none_for_empty() {
    assert_eq!(parse_decimal_value(b""), None);
}

#[test]
fn should_parse_decimal_value_returns_none_for_non_digit() {
    assert_eq!(parse_decimal_value(b"abc"), None);
}

#[test]
fn should_parse_pdf_date_with_d_prefix_and_full_timestamp() {
    assert_eq!(
        parse_pdf_date_string("D:20240315103045").expect("pure-ASCII date must parse"),
        "2024-03-15T10:30:45Z"
    );
}

#[test]
fn should_parse_pdf_date_with_d_prefix_date_only() {
    assert_eq!(
        parse_pdf_date_string("D:20240315").expect("pure-ASCII date must parse"),
        "2024-03-15T00:00:00Z"
    );
}

#[test]
fn should_parse_pdf_date_without_d_prefix() {
    assert_eq!(
        parse_pdf_date_string("20240315").expect("pure-ASCII date must parse"),
        "2024-03-15T00:00:00Z"
    );
}

#[test]
fn should_return_raw_string_for_malformed_date() {
    assert_eq!(
        parse_pdf_date_string("bad").expect("short input is not an error"),
        "bad"
    );
}

/// Regression test for GH#1422: a `/ModDate`/`/CreationDate` string whose
/// digit portion contains a non-ASCII byte inside the range
/// `parse_pdf_date_string` needs to slice must return an `Err` carrying
/// the offending string and the required-ASCII length, never panic.
///
/// The literal below reproduces the exact byte layout from the issue's
/// panic message ("end byte index 4 is not a char boundary; it is inside
/// ... (bytes 3..6)"): three ASCII digits, then the Unicode replacement
/// character `U+FFFD` (a 3-byte UTF-8 sequence, exactly what
/// `extract_lopdf_string`'s `String::from_utf8_lossy` substitutes for an
/// invalid byte in the raw `/Info` string) starting at byte offset 3, so
/// the unfixed code's `&digits[..4]` slice would land inside it.
#[test]
fn should_return_error_when_pdf_date_contains_non_ascii_byte_in_required_range() {
    let raw = "D:202\u{FFFD}0315103045";
    let digits = raw.strip_prefix("D:").expect("literal has D: prefix");
    assert_eq!(
        &digits[3..6],
        "\u{FFFD}",
        "test fixture must place the non-ASCII char at bytes [3..6) of `digits`, matching \
         the issue's reported byte range"
    );

    let err = parse_pdf_date_string(raw).expect_err("non-ASCII byte in required range must error");

    assert_eq!(
        err.raw, raw,
        "error must carry the original date string for diagnostics"
    );
    assert_eq!(
        err.required_ascii_bytes, FULL_TIMESTAMP_ASCII_BYTES,
        "digits is long enough for a full timestamp, so the full 14-byte ASCII \
         requirement applies"
    );
    assert!(
        err.to_string().contains("not pure ASCII"),
        "error message must explain the root cause, got: {}",
        err
    );
    assert!(
        err.to_string().contains(raw),
        "error message must include the offending input for diagnostics, got: {}",
        err
    );
}

/// A date string too short to be a recognizable date at all (below
/// [`DATE_ONLY_ASCII_BYTES`]) is not an ASCII-boundary problem — it must
/// keep returning `Ok` with the original text unchanged, exactly like the
/// pre-existing malformed-input fallback.
#[test]
fn should_return_raw_string_ok_when_non_ascii_date_is_too_short_to_parse() {
    let raw = "ø1";
    assert_eq!(
        parse_pdf_date_string(raw).expect("too-short input is not an ASCII error"),
        raw
    );
}

fn prev_of(section: &[u8]) -> Option<usize> {
    section_prev(section, 0, &mut ScanMeter::default())
}

#[test]
fn should_extract_prev_from_trailer_with_prev_key() {
    let section = b"xref\n0 0\ntrailer\n<</Size 5 /Root 1 0 R /Prev 100>>\nstartxref\n";
    assert_eq!(prev_of(section), Some(100));
}

#[test]
fn should_return_none_when_no_prev_in_trailer() {
    let section = b"xref\n0 0\ntrailer\n<</Size 4 /Root 1 0 R>>\nstartxref\n";
    assert_eq!(prev_of(section), None);
}

#[test]
fn should_return_none_when_no_trailer_keyword() {
    assert_eq!(prev_of(b"not a trailer at all"), None);
}

#[test]
fn should_read_prev_after_a_nested_dictionary_in_the_trailer() {
    let section = b"xref\n0 0\ntrailer\n<</Info <</Author (a)>> /Prev 77>>\n";
    assert_eq!(prev_of(section), Some(77));
}

#[test]
fn should_ignore_prev_inside_a_nested_dictionary() {
    let section = b"xref\n0 0\ntrailer\n<</Info <</Prev 5>> /Size 1>>\n";
    assert_eq!(prev_of(section), None);
}

#[test]
fn should_read_prev_from_a_cross_reference_stream_dictionary() {
    let section = b"12 0 obj\n<</Type /XRef /W [1 2 1] /DecodeParms <</Columns 4>> /Prev 4096 /Size 3>>\nstream\n";
    assert_eq!(prev_of(section), Some(4096));
}

#[test]
fn should_skip_classic_table_entries_without_scanning_for_trailer() {
    let mut section = b"xref\n0 2\n".to_vec();
    section.extend_from_slice(b"0000000000 65535 f \n0000000010 00000 n \n");
    section.extend_from_slice(b"trailer\n<</Size 2 /Prev 9>>\n");
    assert_eq!(prev_of(&section), Some(9));
}

#[test]
fn should_fail_closed_on_a_table_count_past_the_end_of_the_file() {
    assert_eq!(prev_of(b"xref\n0 99999999999999999999\ntrailer<</Prev 1>>"), None);
    assert_eq!(prev_of(b"xref\n0 1000000\ntrailer<</Prev 1>>"), None);
}

#[test]
fn should_collect_one_startxref_offset_from_single_save_pdf() {
    let pdf = build_minimal_pdf();
    let offsets = collect_startxref_offsets(&pdf);
    assert_eq!(
        offsets.len(),
        1,
        "single-save PDF must yield exactly one startxref offset"
    );
}

#[test]
fn should_collect_two_startxref_offsets_from_incremental_pdf() {
    let base = build_minimal_pdf();
    let base_xref = parse_last_startxref(&base);
    let pdf = build_incremental_pdf(&base, base_xref);
    let offsets = collect_startxref_offsets(&pdf);
    assert_eq!(
        offsets.len(),
        2,
        "incremental PDF must yield two startxref offsets; got {:?}",
        offsets
    );
}

/// A single-save PDF has no /Prev chain → revisions must be None.
#[test]
#[cfg(feature = "pdf")]
fn should_return_none_for_single_save_pdf() {
    let pdf = build_minimal_pdf();
    let doc = lopdf::Document::load_mem(&pdf).expect("lopdf must parse minimal PDF");
    let result = extract_pdf_xref_revisions(&pdf, &doc);
    assert!(
        result.is_none(),
        "single-save PDF must yield revisions = None, got {:?}",
        result
    );
}

/// An incrementally-updated PDF has one prior save → revisions must be Some with length 1.
#[test]
#[cfg(feature = "pdf")]
fn should_return_one_revision_for_incremental_pdf() {
    let base = build_minimal_pdf();
    let base_xref = parse_last_startxref(&base);
    let pdf = build_incremental_pdf(&base, base_xref);

    let doc = lopdf::Document::load_mem(&pdf).expect("lopdf must parse incremental PDF");
    let revisions = extract_pdf_xref_revisions(&pdf, &doc).expect("incremental PDF must yield Some(revisions)");

    assert_eq!(revisions.len(), 1, "one prior save must yield one revision");
}

/// Each revision's ID must follow the `xref-offset-<N>` pattern.
#[test]
#[cfg(feature = "pdf")]
fn should_produce_revision_ids_in_xref_offset_format() {
    let base = build_minimal_pdf();
    let base_xref = parse_last_startxref(&base);
    let pdf = build_incremental_pdf(&base, base_xref);

    let doc = lopdf::Document::load_mem(&pdf).expect("lopdf must parse incremental PDF");
    let revisions = extract_pdf_xref_revisions(&pdf, &doc).expect("incremental PDF must yield Some(revisions)");

    for rev in &revisions {
        assert!(
            rev.revision_id.starts_with("xref-offset-"),
            "revision_id must start with 'xref-offset-', got '{}'",
            rev.revision_id
        );
        let suffix = &rev.revision_id["xref-offset-".len()..];
        suffix
            .parse::<usize>()
            .expect("revision_id suffix must be a valid usize");
    }
}

/// Revision kind must be Insertion (placeholder).
#[test]
#[cfg(feature = "pdf")]
fn should_use_insertion_as_revision_kind_placeholder() {
    let base = build_minimal_pdf();
    let base_xref = parse_last_startxref(&base);
    let pdf = build_incremental_pdf(&base, base_xref);

    let doc = lopdf::Document::load_mem(&pdf).expect("lopdf must parse incremental PDF");
    let revisions = extract_pdf_xref_revisions(&pdf, &doc).expect("incremental PDF must yield Some(revisions)");

    for rev in &revisions {
        assert!(
            matches!(rev.kind, RevisionKind::Insertion),
            "kind must be Insertion placeholder"
        );
    }
}

/// Anchor must be None for all revisions.
#[test]
#[cfg(feature = "pdf")]
fn should_produce_no_anchor_for_pdf_revisions() {
    let base = build_minimal_pdf();
    let base_xref = parse_last_startxref(&base);
    let pdf = build_incremental_pdf(&base, base_xref);

    let doc = lopdf::Document::load_mem(&pdf).expect("lopdf must parse incremental PDF");
    let revisions = extract_pdf_xref_revisions(&pdf, &doc).expect("incremental PDF must yield Some(revisions)");

    for rev in &revisions {
        assert!(rev.anchor.is_none(), "anchor must be None for PDF revisions");
    }
}

/// Delta must be empty (content extraction deferred).
#[test]
#[cfg(feature = "pdf")]
fn should_produce_empty_delta_for_pdf_revisions() {
    let base = build_minimal_pdf();
    let base_xref = parse_last_startxref(&base);
    let pdf = build_incremental_pdf(&base, base_xref);

    let doc = lopdf::Document::load_mem(&pdf).expect("lopdf must parse incremental PDF");
    let revisions = extract_pdf_xref_revisions(&pdf, &doc).expect("incremental PDF must yield Some(revisions)");

    for rev in &revisions {
        assert!(rev.delta.content.is_empty(), "delta.content must be empty (deferred)");
        assert!(
            rev.delta.table_changes.is_empty(),
            "delta.table_changes must be empty (deferred)"
        );
    }
}

/// PDF with an /Info dictionary carrying /Author and /ModDate surfaces
/// those values in every revision.
#[test]
#[cfg(feature = "pdf")]
fn should_surface_author_and_timestamp_from_info_dict() {
    use lopdf::{Dictionary, Document, Object, ObjectId};

    let base = build_minimal_pdf();
    let base_xref = parse_last_startxref(&base);
    let pdf_bytes = build_incremental_pdf(&base, base_xref);

    let mut doc = Document::load_mem(&pdf_bytes).expect("lopdf must parse incremental PDF");

    let mut info = Dictionary::new();
    info.set(
        "Author",
        Object::String(b"Test Author".to_vec(), lopdf::StringFormat::Literal),
    );
    info.set(
        "ModDate",
        Object::String(b"D:20240101120000".to_vec(), lopdf::StringFormat::Literal),
    );
    let info_id: ObjectId = (99, 0);
    doc.objects.insert(info_id, Object::Dictionary(info));
    doc.trailer.set("Info", Object::Reference(info_id));

    let revisions = extract_pdf_xref_revisions(&pdf_bytes, &doc).expect("incremental PDF must yield Some(revisions)");

    let rev = &revisions[0];
    assert_eq!(
        rev.author.as_deref(),
        Some("Test Author"),
        "author must be extracted from /Info"
    );
    assert_eq!(
        rev.timestamp.as_deref(),
        Some("2024-01-01T12:00:00Z"),
        "timestamp must be extracted and formatted from /Info/ModDate"
    );
}

/// End-to-end regression test for GH#1422, reproducing the reported crash
/// through the actual production code path rather than calling
/// `parse_pdf_date_string` directly.
///
/// The `/Info/ModDate` bytes below contain a single invalid UTF-8 byte
/// (`0xFF`, which is never a valid leading byte) at the position that
/// puts the resulting `U+FFFD` replacement character produced by
/// `extract_lopdf_string`'s `String::from_utf8_lossy` exactly where the
/// original issue's panic occurred: spanning bytes `[3..6)` of the
/// "D:"-stripped digit string, so the unfixed `&digits[..4]` slice lands
/// inside it and panics with "end byte index 4 is not a char boundary".
///
/// Before the fix this test would panic (and abort the test binary,
/// exactly mirroring the SIGABRT reported over the Go/cgo FFI boundary,
/// since a panic here cannot be caught after the fact — it must never
/// happen). After the fix, `extract_pdf_xref_revisions` must return
/// normally with the revision's timestamp falling back to the raw,
/// unparsed (lossily-decoded) string instead of a formatted ISO-8601 date.
#[test]
#[cfg(feature = "pdf")]
fn should_not_panic_when_info_moddate_contains_non_utf8_bytes() {
    use lopdf::{Dictionary, Document, Object, ObjectId};

    let base = build_minimal_pdf();
    let base_xref = parse_last_startxref(&base);
    let pdf_bytes = build_incremental_pdf(&base, base_xref);

    let mut doc = Document::load_mem(&pdf_bytes).expect("lopdf must parse incremental PDF");

    let mut info = Dictionary::new();
    // "D:202" (5 ASCII bytes) + invalid byte 0xFF + "0315103045" (10 ASCII
    // bytes). `String::from_utf8_lossy` replaces the lone 0xFF with one
    // U+FFFD (3 bytes), so in the decoded string the digit portion
    // ("202\u{FFFD}0315103045") has that replacement character spanning
    // bytes [3..6) — squarely inside the year slice `&digits[..4]`. ~keep
    let corrupt_mod_date: &[u8] = b"D:202\xFF0315103045";
    info.set(
        "ModDate",
        Object::String(corrupt_mod_date.to_vec(), lopdf::StringFormat::Literal),
    );
    let info_id: ObjectId = (99, 0);
    doc.objects.insert(info_id, Object::Dictionary(info));
    doc.trailer.set("Info", Object::Reference(info_id));

    let revisions = extract_pdf_xref_revisions(&pdf_bytes, &doc)
        .expect("incremental PDF must still yield Some(revisions) despite the corrupt date");

    let rev = &revisions[0];
    assert_eq!(
        rev.timestamp.as_deref(),
        Some("D:202\u{FFFD}0315103045"),
        "an unparseable (non-ASCII) date must fall back to the raw lossily-decoded string, \
         not panic and not silently disappear"
    );
}

/// A linearized file's `startxref` names the first-page xref near byte 0, whose `/Prev` is
/// the main xref of the same save; neither is a historical revision.
fn build_linearized_pdf(padding: usize) -> Vec<u8> {
    const FIRST_PAGE_END: usize = 400;
    let mut head = b"%PDF-1.5\n1 0 obj\n<</Linearized 1 /L 99999999 /E 400 /N 1 /T 0>>\nendobj\n".to_vec();
    let first_page_xref = head.len();
    let first_page_section_len = b"xref\n0 1\n0000000000 65535 f \ntrailer\n<</Size 1 /Prev 0000000000>>\n".len();
    assert!(first_page_xref + first_page_section_len < FIRST_PAGE_END);
    let main_xref = FIRST_PAGE_END + padding;
    head.extend_from_slice(
        format!("xref\n0 1\n0000000000 65535 f \ntrailer\n<</Size 1 /Prev {main_xref:010}>>\n").as_bytes(),
    );
    head.resize(FIRST_PAGE_END, b' ');
    head.extend(std::iter::repeat_n(b'x', padding));
    assert_eq!(head.len(), main_xref);
    head.extend_from_slice(b"xref\n0 1\n0000000000 65535 f \ntrailer\n<</Size 1>>\n");
    head.extend_from_slice(format!("startxref\n{first_page_xref}\n%%EOF\n").as_bytes());
    head
}

#[test]
fn should_report_no_revision_for_the_first_page_trailer_of_a_linearized_file() {
    let pdf = build_linearized_pdf(2048);
    let first_page_xref = parse_last_startxref(&pdf);
    assert!(first_page_xref < 400, "fixture must put the first-page xref before /E");
    assert_eq!(
        prev_of(&pdf[first_page_xref..]),
        Some(400 + 2048),
        "fixture must carry a first-page /Prev to the main xref"
    );
    assert!(
        collect_prev_chain(&pdf, first_page_xref).is_empty(),
        "the first-page /Prev is the main xref of the same save, not a revision"
    );
}

#[test]
fn should_report_the_first_page_xref_of_an_updated_linearized_file_as_one_revision() {
    let mut pdf = build_linearized_pdf(64);
    let first_page_xref = parse_last_startxref(&pdf);
    let update = pdf.len();
    pdf.extend_from_slice(
        format!("xref\n0 0\ntrailer\n<</Size 1 /Prev {first_page_xref}>>\nstartxref\n{update}\n%%EOF\n").as_bytes(),
    );
    assert_eq!(collect_prev_chain(&pdf, update), vec![first_page_xref]);
}

#[test]
fn should_stop_reading_at_the_trailer_of_a_huge_linearized_file() {
    let pdf = build_linearized_pdf(8 * 1024 * 1024);
    let mut meter = ScanMeter::default();
    let chain = collect_prev_chain_metered(&pdf, parse_last_startxref(&pdf), &mut meter);
    assert!(chain.is_empty());
    assert!(
        meter.bytes <= MAX_TRAILER_DICT_BYTES + LINEARIZATION_SEARCH_BYTES,
        "read {} bytes of an {} byte file",
        meter.bytes,
        pdf.len()
    );
}

#[test]
fn should_not_scan_a_huge_file_when_the_xref_is_a_stream_without_prev() {
    let mut pdf = b"%PDF-1.5\n".to_vec();
    let xref = pdf.len();
    pdf.extend_from_slice(b"7 0 obj\n<</Type /XRef /Size 8 /W [1 2 1] /Length 0>>\nstream\n\nendstream\nendobj\n");
    pdf.extend(std::iter::repeat_n(b'x', 16 * 1024 * 1024));
    let mut meter = ScanMeter::default();
    assert!(collect_prev_chain_metered(&pdf, xref, &mut meter).is_empty());
    assert!(
        meter.bytes <= MAX_TRAILER_DICT_BYTES + LINEARIZATION_SEARCH_BYTES,
        "read {} bytes of a {} byte file",
        meter.bytes,
        pdf.len()
    );
}

#[test]
fn should_walk_a_chain_of_xref_streams_through_prev() {
    let mut pdf = b"%PDF-1.5\n".to_vec();
    let first = pdf.len();
    pdf.extend_from_slice(b"7 0 obj\n<</Type /XRef /Size 8>>\nstream\n\nendstream\nendobj\n");
    let second = pdf.len();
    pdf.extend_from_slice(
        format!("9 0 obj\n<</Type /XRef /Size 10 /Prev {first}>>\nstream\n\nendstream\nendobj\n").as_bytes(),
    );
    let third = pdf.len();
    pdf.extend_from_slice(
        format!("11 0 obj\n<</Type /XRef /Size 12 /Prev {second}>>\nstream\n\nendstream\nendobj\n").as_bytes(),
    );
    assert_eq!(collect_prev_chain(&pdf, third), vec![first, second]);
}

#[test]
fn should_stop_on_a_prev_loop_and_on_a_prev_past_the_end() {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let at = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 0\ntrailer\n<</Prev {at}>>\n").as_bytes());
    assert!(collect_prev_chain(&pdf, at).is_empty());
    let mut past = b"%PDF-1.4\nxref\n0 0\ntrailer\n<</Prev 99999999>>\n".to_vec();
    past.push(b'\n');
    assert!(collect_prev_chain(&past, 9).is_empty());
    assert!(collect_prev_chain(&past, 0).is_empty(), "offset 0 is a rebuilt table");
    assert!(collect_prev_chain(&past, past.len() + 5).is_empty());
}

fn corpus_revisions(relative: &str) -> Option<Option<Vec<DocumentRevision>>> {
    let required = std::env::var_os("XBERG_REQUIRE_TEST_FIXTURES").is_some_and(|value| value == "1");
    let Some(bytes) = crate::utils::read_test_fixture(relative) else {
        assert!(!required, "XBERG_REQUIRE_TEST_FIXTURES=1 but {relative} is missing");
        eprintln!("SKIP: {relative} not available");
        return None;
    };
    let native = crate::pdf::native::NativeDocument::open_owned_bytes_with_passwords(
        bytes::Bytes::from(bytes),
        &[],
        Default::default(),
    )
    .unwrap_or_else(|e| panic!("{relative}: native engine must open it: {e:?}"));
    let graph = object_graph::NativeObjectGraph::new(&native.doc);
    Some(extract_pdf_xref_revisions(native.doc.source_bytes(), &graph))
}

/// A linearized file with a classic first-page trailer: its `/Prev` was reported as a
/// revision although the file has only ever been saved once.
#[test]
#[cfg(feature = "pdf")]
fn should_report_no_phantom_revision_for_a_linearized_corpus_file() {
    let Some(revisions) = corpus_revisions("pdf_scanned/nougat_001_scanned.pdf") else {
        return;
    };
    assert!(revisions.is_none(), "phantom revisions: {revisions:?}");
}
