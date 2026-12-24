//! Unit tests for [`super`].
//!
//! Split out of `cmap.rs` purely for file size, mirroring the split used for
//! `document.rs`/`document/tests.rs` and `extractors/text/mod.rs`/`extractors/text/tests.rs`. ~keep

use super::*;

#[test]
fn test_parse_bfchar_single() {
    let data = b"beginbfchar\n<0041> <0041>\nendbfchar";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.get(&0x41).as_deref(), Some("A"));
}

#[test]
fn test_parse_bfchar_multiple() {
    let data = b"beginbfchar\n<0041> <0041>\n<0042> <0042>\n<0043> <0043>\nendbfchar";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.get(&0x41).as_deref(), Some("A"));
    assert_eq!(cmap.get(&0x42).as_deref(), Some("B"));
    assert_eq!(cmap.get(&0x43).as_deref(), Some("C"));
}

#[test]
fn test_large_bfrange_compresses_and_resolves() {
    // A 513-code contiguous range collapses into `ranges`, leaving `chars`
    // empty, and still resolves via computed range lookup. ~keep
    let data = b"beginbfrange\n<0100> <0300> <0500>\nendbfrange";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert!(!cmap.ranges.is_empty(), "large contiguous range should compress");
    assert!(cmap.chars.is_empty(), "compressed codes should leave `chars`");
    assert_eq!(cmap.get(&0x100).as_deref(), Some("\u{0500}"));
    assert_eq!(cmap.get(&0x300).as_deref(), Some("\u{0700}"));
    assert_eq!(cmap.get(&0x0FF), None);
    assert_eq!(cmap.get(&0x301), None);
}

#[test]
fn test_bfchar_override_survives_range_compression() {
    // A bfchar after a bfrange wins for that code (§9.10.3); compression must
    // not swallow it (it breaks contiguity and stays in `chars`). ~keep
    let data = b"beginbfrange\n<0100> <0300> <0500>\nendbfrange\n\
                 beginbfchar\n<0200> <0041>\nendbfchar";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.get(&0x200).as_deref(), Some("A"), "later bfchar must win");
    assert_eq!(cmap.get(&0x1FF).as_deref(), Some("\u{05FF}"));
    assert_eq!(cmap.get(&0x201).as_deref(), Some("\u{0601}"));
}

#[test]
fn test_parse_bfchar_non_ascii() {
    let data = b"beginbfchar\n<00E9> <00E9>\nendbfchar";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.get(&0xE9).as_deref(), Some("é"));
}

#[test]
fn test_parse_bfrange_simple() {
    let data = b"beginbfrange\n<0041> <0043> <0041>\nendbfrange";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.get(&0x41).as_deref(), Some("A"));
    assert_eq!(cmap.get(&0x42).as_deref(), Some("B"));
    assert_eq!(cmap.get(&0x43).as_deref(), Some("C"));
}

#[test]
fn test_parse_bfrange_ascii_printable() {
    let data = b"beginbfrange\n<0020> <007E> <0020>\nendbfrange";
    let cmap = parse_tounicode_cmap(data).unwrap();

    assert_eq!(cmap.get(&0x20).as_deref(), Some(" "));
    assert_eq!(cmap.get(&0x30).as_deref(), Some("0"));
    assert_eq!(cmap.get(&0x41).as_deref(), Some("A"));
    assert_eq!(cmap.get(&0x7A).as_deref(), Some("z"));
    assert_eq!(cmap.get(&0x7E).as_deref(), Some("~"));
}

#[test]
fn test_parse_mixed_bfchar_bfrange() {
    let data = b"beginbfchar\n<0041> <0058>\nendbfchar\nbeginbfrange\n<0042> <0044> <0042>\nendbfrange";
    let cmap = parse_tounicode_cmap(data).unwrap();

    assert_eq!(cmap.get(&0x41).as_deref(), Some("X"));
    assert_eq!(cmap.get(&0x42).as_deref(), Some("B"));
    assert_eq!(cmap.get(&0x43).as_deref(), Some("C"));
    assert_eq!(cmap.get(&0x44).as_deref(), Some("D"));
}

#[test]
fn test_parse_empty_cmap() {
    let data = b"";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert!(cmap.is_empty());
}

#[test]
fn test_parse_cmap_with_whitespace() {
    let data = b"beginbfchar\n  <0041>    <0041>  \n  <0042>  <0042>\nendbfchar";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.get(&0x41).as_deref(), Some("A"));
    assert_eq!(cmap.get(&0x42).as_deref(), Some("B"));
}

#[test]
fn test_parse_bfchar_line() {
    assert_eq!(parse_bfchar_line("<0041> <0041>"), vec![(0x41, "A".to_string())]);
    assert_eq!(parse_bfchar_line("<00E9> <00E9>"), vec![(0xE9, "é".to_string())]);
    assert!(parse_bfchar_line("invalid line").is_empty());
}

#[test]
fn test_parse_bfchar_multiple_pairs_per_line() {
    let result = parse_bfchar_line("<01> <0041> <02> <0042> <03> <0043>");
    assert_eq!(result.len(), 3);
    assert_eq!(result[0], (0x01, "A".to_string()));
    assert_eq!(result[1], (0x02, "B".to_string()));
    assert_eq!(result[2], (0x03, "C".to_string()));
}

#[test]
fn test_parse_bfrange_line() {
    let result = parse_bfrange_line("<0041> <0043> <0041>", &mut { MAX_CMAP_CHAR_MAPPINGS }).unwrap();
    assert_eq!(result.len(), 3);
    assert_eq!(result[0], (0x41, "A".to_string()));
    assert_eq!(result[1], (0x42, "B".to_string()));
    assert_eq!(result[2], (0x43, "C".to_string()));
}

#[test]
fn test_parse_bfrange_line_single_char() {
    let result = parse_bfrange_line("<0041> <0041> <0041>", &mut { MAX_CMAP_CHAR_MAPPINGS }).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0], (0x41, "A".to_string()));
}

#[test]
fn test_parse_bfrange_line_invalid() {
    assert!(parse_bfrange_line("invalid", &mut { MAX_CMAP_CHAR_MAPPINGS }).is_none());
}

#[test]
fn test_extract_sections() {
    let content = "before\nbeginbfchar\ndata1\nendbfchar\nmiddle\nbeginbfchar\ndata2\nendbfchar\nafter";
    let sections = extract_sections(content, "beginbfchar", "endbfchar");
    assert_eq!(sections.len(), 2);
    assert!(sections[0].contains("data1"));
    assert!(sections[1].contains("data2"));
}

#[test]
fn test_extract_sections_none() {
    let content = "no sections here";
    let sections = extract_sections(content, "beginbfchar", "endbfchar");
    assert_eq!(sections.len(), 0);
}

#[test]
fn test_parse_cid_to_unicode() {
    let data = b"beginbfchar\n<0041> <0041>\nendbfchar";
    let cmap = parse_cid_to_unicode(data).unwrap();
    assert_eq!(cmap.get(&0x41).as_deref(), Some("A"));
}

#[test]
fn test_parse_hex_case_insensitive() {
    let data = b"beginbfchar\n<00aB> <00Ab>\nendbfchar";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.get(&0xAB).as_deref(), Some("«"));
}

#[test]
fn test_parse_multiple_sections() {
    let data = b"beginbfchar\n<0041> <0041>\nendbfchar\nbeginbfchar\n<0042> <0042>\nendbfchar";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.len(), 2);
    assert_eq!(cmap.get(&0x41).as_deref(), Some("A"));
    assert_eq!(cmap.get(&0x42).as_deref(), Some("B"));
}

#[test]
fn test_parse_bfchar_ligature() {
    let data = b"beginbfchar\n<000C> <00660069>\nendbfchar";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.get(&0x0C).as_deref(), Some("fi"));
}

#[test]
fn test_parse_bfchar_multiple_ligatures() {
    let data = b"beginbfchar\n<000B> <00660066>\n<000C> <00660069>\n<000D> <0066006C>\nendbfchar";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.get(&0x0B).as_deref(), Some("ff"));
    assert_eq!(cmap.get(&0x0C).as_deref(), Some("fi"));
    assert_eq!(cmap.get(&0x0D).as_deref(), Some("fl"));
}

#[test]
fn test_parse_bfrange_array_ligatures() {
    let data = b"beginbfrange\n<005F> <0061> [<00660066> <00660069> <00660066006C>]\nendbfrange";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.get(&0x5F).as_deref(), Some("ff"));
    assert_eq!(cmap.get(&0x60).as_deref(), Some("fi"));
    assert_eq!(cmap.get(&0x61).as_deref(), Some("ffl"));
}

#[test]
fn test_parse_bfrange_array_mixed() {
    let data = b"beginbfrange\n<0010> <0012> [<0041> <00660069> <0043>]\nendbfrange";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.get(&0x10).as_deref(), Some("A"));
    assert_eq!(cmap.get(&0x11).as_deref(), Some("fi"));
    assert_eq!(cmap.get(&0x12).as_deref(), Some("C"));
}

#[test]
fn test_parse_zekat_cmap() {
    let cmap_data = r#"
/CIDInit /ProcSet findresource begin
19 dict begin
begincmap
/CIDSystemInfo
<< /Registry (Adobe)
/Ordering (UCS)
/Supplement 0
>> def
/CMapName /Adobe-Identity-UCS def
/CMapType 2 def
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
1 beginbfrange
<0003> <0004> <0020>
endbfrange
3 beginbfchar
<000F> <002C>
<0011> <002E>
<0024> <0041>
endbfchar
1 beginbfrange
<0027> <0029> <0044>
endbfrange
2 beginbfchar
<002C> <0049>
<002E> <004B>
endbfchar
2 beginbfrange
<0030> <0032> <004D>
<0035> <0037> <0052>
endbfrange
2 beginbfchar
<0039> <0056>
<003D> <005A>
endbfchar
5 beginbfrange
<0044> <0048> <0061>
<004A> <004C> <0067>
<004E> <0053> <006B>
<0055> <0059> <0072>
<005C> <005D> <0079>
endbfrange
5 beginbfchar
<006B> <00E2>
<006F> <00E7>
<007C> <00F6>
<0081> <00FC>
<00AB> <2026>
endbfchar
1 beginbfrange
<00B3> <00B4> <201C>
endbfrange
4 beginbfchar
<00C6> <00C2>
<00D5> <0131>
<00F7> <011F>
<00FA> <015F>
endbfchar
endcmap
CMapName currentdict /CMap defineresource pop
end
end
"#
    .as_bytes();

    let cmap = parse_tounicode_cmap(cmap_data).expect("Failed to parse CMap");

    assert_eq!(cmap.get(&0x3D).as_deref(), Some("Z"));
    assert_eq!(cmap.get(&0x24).as_deref(), Some("A"));
    assert_eq!(cmap.get(&0xC6).as_deref(), Some("\u{00C2}"));
}

/// `/WMode 1 def` on a CMap stream marks the font as vertical writing,
/// even when the CMap name does not advertise a `-V` suffix. This is the
/// authoritative signal per ISO 32000-1 §9.7.5.4 and is required for
/// embedded CMap streams used by tategaki layouts where the writer keeps
/// a horizontal-shaped CMap name but flips the writing mode internally.
#[test]
fn test_parse_wmode_vertical() {
    let data = b"\
/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def
/CMapName /Adobe-Identity-UCS def
/CMapType 2 def
/WMode 1 def
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
1 beginbfchar
<0041> <0041>
endbfchar
endcmap
CMapName currentdict /CMap defineresource pop
end
end
";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.wmode, 1, "explicit /WMode 1 def must set vertical writing");
    assert_eq!(cmap.get(&0x41).as_deref(), Some("A"));
    assert_eq!(cmap.code_width, 2);
}

/// Default WMode is `0` (horizontal) when the directive is absent. Most
/// ToUnicode CMaps for horizontal text omit `/WMode` entirely; this
/// guards the dominant code path.
#[test]
fn test_parse_wmode_default_horizontal() {
    let data = b"beginbfchar\n<0041> <0041>\nendbfchar";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.wmode, 0, "missing /WMode must default to horizontal");
}

/// `/WMode 0 def` is a no-op but must be parsed without warning.
#[test]
fn test_parse_wmode_explicit_horizontal() {
    let data = b"\
begincmap
/WMode 0 def
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
1 beginbfchar
<0041> <0041>
endbfchar
endcmap
";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.wmode, 0);
}

/// M5: a `/WMode N def` directive that lives inside a PostScript
/// comment (`%` to end-of-line, §3.3.1) must NOT flip the writing
/// mode. Without comment-stripping, this commented-out producer
/// debug line would silently switch a horizontal CMap to vertical.
#[test]
fn test_parse_wmode_ignored_inside_postscript_comment() {
    let data = b"\
begincmap
% /WMode 1 def
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
1 beginbfchar
<0041> <0041>
endbfchar
endcmap
";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(
        cmap.wmode, 0,
        "/WMode 1 def inside a PostScript comment must be ignored"
    );
}

/// M5 corollary: a legitimate `/WMode 1 def` on a later line is
/// still picked up even when an earlier line carries an unrelated
/// comment.
#[test]
fn test_parse_wmode_after_comment_still_seen() {
    let data = b"\
begincmap
% some prologue comment unrelated to wmode
/WMode 1 def
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
1 beginbfchar
<0041> <0041>
endbfchar
endcmap
";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(cmap.wmode, 1);
}

/// M6: a non-standard `/WMode 2 def` must NOT silently flip writing
/// mode; the spec only defines 0 and 1 (§9.7.5.4). Parser returns
/// None (callers fall back to horizontal default) and emits a warn
/// log so producer bugs are diagnosable.
#[test]
fn test_parse_wmode_non_standard_value_falls_back() {
    let data = b"\
begincmap
/WMode 2 def
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
1 beginbfchar
<0041> <0041>
endbfchar
endcmap
";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert_eq!(
        cmap.wmode, 0,
        "/WMode 2 def is non-standard; parser must fall back to horizontal"
    );
}

// ------------------------------------------------------------------
// Malformed-input regression tests (fail-loudly / degraded / empty
// classification for `parse_tounicode_cmap`).
//
// `capture_warnings` installs a minimal in-process `tracing::Subscriber`
// that records event messages, scoped only to the closure passed to it.
// It is test-only code living entirely in this module — no production
// type is touched to make these assertions possible. ~keep
// ------------------------------------------------------------------

#[derive(Clone, Default)]
struct RecordingSubscriber {
    messages: Arc<Mutex<Vec<String>>>,
}

#[derive(Default)]
struct MessageVisitor(Vec<String>);

impl tracing::field::Visit for MessageVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push(format!("{}={value:?}", field.name()));
    }
}

impl tracing::Subscriber for RecordingSubscriber {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        self.messages.lock_or_recover().push(visitor.0.join(" "));
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

/// Run `f` under a subscriber that records every tracing event message,
/// returning them in emission order.
fn capture_warnings<F: FnOnce()>(f: F) -> Vec<String> {
    let subscriber = RecordingSubscriber::default();
    let messages = Arc::clone(&subscriber.messages);
    tracing::subscriber::with_default(subscriber, f);
    messages.lock_or_recover().clone()
}

/// FATAL: a non-empty stream with none of the CMap structural keywords is
/// not a CMap at all — any mapping derived from it would be arbitrary, so
/// the parser must fail loudly instead of returning a silently empty
/// CMap indistinguishable from a font that legitimately maps nothing.
#[test]
fn garbage_stream_without_cmap_syntax_is_rejected() {
    let data = b"RANDOM BINARY GARBAGE, NOT A CMAP STREAM AT ALL 0xDEADBEEF 1234567890";
    let err = parse_tounicode_cmap(data)
        .expect_err("a stream with no CMap keywords at all must be rejected, not silently empty");
    let message = err.to_string();
    assert!(
        message.to_lowercase().contains("cmap"),
        "error message should name the defect: {message}"
    );
}

/// LEGITIMATELY EMPTY: a zero-length stream is not evidence of
/// corruption — some producers emit an empty ToUnicode stream for a font
/// that genuinely maps nothing. No warning should fire.
#[test]
fn zero_length_stream_is_legitimately_empty_without_warning() {
    let logs = capture_warnings(|| {
        let cmap = parse_tounicode_cmap(b"").unwrap();
        assert!(cmap.is_empty());
    });
    assert!(
        logs.is_empty(),
        "a zero-length stream must not warn, it is a legitimate empty CMap: {logs:?}"
    );
}

/// DEGRADED (truncation): a `beginbfchar` block with no matching
/// `endbfchar` before EOF is dropped, not guessed at, and the defect is
/// surfaced via `tracing::warn!` rather than silently disappearing.
#[test]
fn truncated_bfchar_block_is_dropped_with_warning() {
    let data = b"beginbfchar\n<0041> <0041>\n";
    let logs = capture_warnings(|| {
        let cmap = parse_tounicode_cmap(data).expect("truncation is degraded, not fatal");
        assert!(
            cmap.is_empty(),
            "a block with no closing endbfchar must be dropped entirely, not partially guessed"
        );
    });
    assert!(
        logs.iter()
            .any(|m| m.contains("beginbfchar") && m.contains("endbfchar")),
        "expected a WARN naming the truncated beginbfchar block, got: {logs:?}"
    );
}

/// DEGRADED (truncation): the same defect class for `begincodespacerange`,
/// verifying that dropping one section type does not lose unrelated
/// sections (`beginbfchar` is scanned independently) and that the
/// dropped section's effect (2-byte `code_width`) is correctly absent.
#[test]
fn truncated_codespacerange_block_is_dropped_with_warning() {
    let data = b"begincodespacerange\n<0000> <FFFF>\nbeginbfchar\n<0041> <0041>\nendbfchar";
    let logs = capture_warnings(|| {
        let cmap = parse_tounicode_cmap(data).unwrap();
        assert_eq!(
            cmap.code_width, 1,
            "an unterminated codespacerange section must not set code_width"
        );
        assert_eq!(
            cmap.get(&0x41).as_deref(),
            Some("A"),
            "the unrelated, well-formed bfchar block must still parse"
        );
    });
    assert!(
        logs.iter()
            .any(|m| m.contains("begincodespacerange") && m.contains("endcodespacerange")),
        "expected a WARN naming the truncated codespacerange block, got: {logs:?}"
    );
}

/// DEGRADED (malformed hex): a line with an unparseable src code is
/// dropped, its well-formed neighbor still parses, and the defect is
/// surfaced via `tracing::warn!`.
#[test]
fn malformed_bfchar_hex_operand_is_skipped_with_warning() {
    let data = b"beginbfchar\n<0041> <0041>\n<ZZZZ> <0042>\nendbfchar";
    let logs = capture_warnings(|| {
        let cmap = parse_tounicode_cmap(data).unwrap();
        assert_eq!(cmap.get(&0x41).as_deref(), Some("A"), "well-formed entry still parses");
        assert_eq!(cmap.len(), 1, "the malformed entry must not appear in the map");
    });
    assert!(
        logs.iter()
            .any(|m| m.contains("bfchar") && m.contains("failed to parse")),
        "expected a WARN about the malformed bfchar line, got: {logs:?}"
    );
}

/// A parse failure now reaching `LazyCMap::get()` must be memoized: the
/// `Err` arm's `tracing::warn!` fires at most once per `LazyCMap`, not
/// once per character, since `get()` sits on the per-character decode
/// path (`FontInfo::char_to_unicode`).
#[test]
fn lazy_cmap_memoizes_a_parse_failure_and_warns_once() {
    const CONFIDENTIAL_MARKER: &str = "CONFIDENTIAL_CMAP_NAME_9c12";
    let data = format!("RANDOM BINARY GARBAGE {CONFIDENTIAL_MARKER}").into_bytes();
    let lazy = LazyCMap::new(data);
    let logs = capture_warnings(|| {
        assert!(lazy.get().is_none(), "a garbage stream must fail to parse");
        assert!(lazy.get().is_none(), "second call must reuse the memoized failure");
        assert!(lazy.get().is_none(), "third call must reuse the memoized failure");
    });
    let failure_warnings = logs
        .iter()
        .filter(|message| {
            message.contains("operation=\"parse_tounicode_cmap\"")
                && message.contains("error_code=\"font_error\"")
                && message.contains("message=PDF operation degraded")
        })
        .collect::<Vec<_>>();
    assert_eq!(
        failure_warnings.len(),
        1,
        "LazyCMap::get() must warn on a parse failure exactly once, not per call: {logs:?}"
    );
    assert!(!format!("{logs:?}").contains(CONFIDENTIAL_MARKER));
}

#[test]
fn test_bfrange_lines_cannot_expand_past_the_total_mapping_cap() {
    let lines = 1_200u32;
    let mut data = String::from("beginbfrange\n");
    for i in 0..lines {
        let start = i * 10_001;
        data.push_str(&format!("<{start:08X}> <{:08X}> <0041>\n", start + 10_000));
    }
    data.push_str("endbfrange");

    CMAP_INSERT_CALLS.set(0);
    let cmap = parse_tounicode_cmap(data.as_bytes()).unwrap();

    // Expanding every record would offer all 12 million.
    let offered = CMAP_INSERT_CALLS.get();
    assert_eq!(offered, MAX_CMAP_CHAR_MAPPINGS);
    assert!(cmap.get(&5).is_some(), "mappings below the cap must survive");
    assert!(
        cmap.get(&((lines - 1) * 10_001 + 5)).is_none(),
        "mappings past the cap must be dropped"
    );
}

#[test]
fn test_first_char_matches_get_for_range_char_and_ligature_hits() {
    let data =
        b"beginbfrange\n<0100> <0300> <0500>\nendbfrange\nbeginbfchar\n<0001> <00660069>\n<0002> <0041>\nendbfchar";
    let cmap = parse_tounicode_cmap(data).unwrap();
    assert!(
        !cmap.ranges.is_empty(),
        "range must compress so the computed branch runs"
    );
    for code in [0x0100u32, 0x0200, 0x0300, 0x0001, 0x0002, 0x0301, 0x0000] {
        let expected = cmap.get(&code).and_then(|s| s.chars().next());
        assert_eq!(cmap.first_char(&code), expected, "code {code:#x}");
    }
    assert_eq!(cmap.first_char(&0x0200), Some('\u{0600}'));
    assert_eq!(cmap.first_char(&0x0001), Some('f'));
    assert_eq!(cmap.first_char(&0x0301), None);
}

#[test]
fn should_map_every_code_of_a_two_byte_bfrange_and_notdefrange() {
    let bfrange = parse_tounicode_cmap(b"beginbfrange\n<0000> <FFFF> <0000>\nendbfrange").unwrap();
    assert_eq!(bfrange.get(&0x4E00).as_deref(), Some("\u{4E00}"));
    assert_eq!(bfrange.get(&0xFFFF).as_deref(), Some("\u{FFFF}"));

    let notdef = parse_tounicode_cmap(b"beginnotdefrange\n<0000> <FFFF> <FFFD>\nendnotdefrange").unwrap();
    assert_eq!(notdef.get(&0x4E00).as_deref(), Some("\u{FFFD}"));
}

#[test]
fn should_map_nothing_for_a_reversed_sequential_range() {
    for data in [
        &b"beginbfrange\n<0042> <0041> <0041>\nendbfrange"[..],
        b"beginnotdefrange\n<0042> <0041> <0041>\nendnotdefrange",
    ] {
        let cmap = parse_tounicode_cmap(data).unwrap();
        assert!(cmap.is_empty(), "{}", String::from_utf8_lossy(data));
    }
}

#[test]
fn should_cut_one_range_at_the_two_byte_code_space() {
    let cmap = parse_tounicode_cmap(b"beginbfrange\n<00000000> <FFFFFFFF> <0041>\nendbfrange").unwrap();
    assert!(cmap.get(&0xFFFF).is_some());
    assert!(cmap.get(&0x1_0000).is_none());
}

#[test]
fn should_bound_expansion_work_when_ranges_redefine_the_same_codes() {
    let range = "<0000> <FFFF> <0041>\n".repeat(200);
    let data = format!("beginbfrange\n{range}endbfrange\nbeginnotdefrange\n{range}endnotdefrange");

    CMAP_INSERT_CALLS.set(0);
    parse_tounicode_cmap(data.as_bytes()).unwrap();

    let offered = CMAP_INSERT_CALLS.get();
    assert!(offered <= MAX_CMAP_CHAR_MAPPINGS, "{offered} mappings expanded");
}

#[test]
fn should_decode_a_multi_unit_bfrange_destination_and_count_up_its_last_character() {
    let cmap =
        parse_tounicode_cmap(b"beginbfrange\n<01> <01> <00660069>\n<02> <03> <006600660069>\nendbfrange").unwrap();
    assert_eq!(cmap.get(&0x01).as_deref(), Some("fi"));
    assert_eq!(cmap.get(&0x02).as_deref(), Some("ffi"));
    assert_eq!(cmap.get(&0x03).as_deref(), Some("ffj"));
}

#[test]
fn should_keep_surrogate_pairs_in_long_destinations() {
    // "A" followed by U+1D70C, written as three UTF-16 units. ~keep
    for data in [
        &b"beginbfchar\n<01> <0041D835DF0C>\nendbfchar"[..],
        b"beginbfrange\n<01> <01> <0041D835DF0C>\nendbfrange",
        b"beginbfrange\n<01> <01> [<0041D835DF0C>]\nendbfrange",
    ] {
        let cmap = parse_tounicode_cmap(data).unwrap();
        assert_eq!(
            cmap.get(&0x01).as_deref(),
            Some("A\u{1D70C}"),
            "{}",
            String::from_utf8_lossy(data)
        );
    }
}

#[test]
fn should_bound_the_memory_of_multi_unit_bfrange_destinations() {
    // ISO 32000-1 §9.10.3 caps a destination string at 512 bytes (1,024 hex digits). ~keep
    let too_long = "0041".repeat(257);
    let data = format!("beginbfrange\n<0000> <00FF> <{too_long}>\nendbfrange");
    assert!(parse_tounicode_cmap(data.as_bytes()).unwrap().is_empty());

    let longest = "0041".repeat(256);
    let ranges: String = (0..100u32)
        .map(|i| format!("<{:04X}> <{:04X}> <{longest}>\n", i * 0x100, i * 0x100 + 0xFF))
        .collect();
    let cmap = parse_tounicode_cmap(format!("beginbfrange\n{ranges}endbfrange").as_bytes()).unwrap();

    let chars: usize = cmap.chars.values().map(|s| s.chars().count()).sum();
    assert!(
        chars > 0 && chars <= MAX_CMAP_CHAR_MAPPINGS,
        "{chars} characters stored"
    );
}

#[test]
fn should_read_every_bfrange_and_notdefrange_entry_on_one_line() {
    let cmap = parse_tounicode_cmap(b"beginbfrange\n<01> <01> <0041> <02> <02> <0042>\nendbfrange").unwrap();
    assert_eq!(cmap.get(&0x01).as_deref(), Some("A"));
    assert_eq!(cmap.get(&0x02).as_deref(), Some("B"));

    let notdef = parse_tounicode_cmap(b"beginnotdefrange\n<01> <01> <0041> <02> <02> <0042>\nendnotdefrange").unwrap();
    assert_eq!(notdef.get(&0x01).as_deref(), Some("A"));
    assert_eq!(notdef.get(&0x02).as_deref(), Some("B"));
}

#[test]
fn should_ignore_entries_after_an_inline_comment() {
    let notdef =
        parse_tounicode_cmap(b"beginnotdefrange\n<01> <01> <0041> % <02> <02> <0042>\nendnotdefrange").unwrap();
    assert_eq!(notdef.get(&0x01).as_deref(), Some("A"));
    assert_eq!(notdef.get(&0x02), None);

    let codespace = parse_tounicode_cmap(b"begincodespacerange\n<00> <FF> % <0000> <FFFF>\nendcodespacerange").unwrap();
    assert_eq!(codespace.code_width, 1);
}

#[test]
fn should_charge_every_notdefrange_record_to_one_budget() {
    // Distinct codes, so no record is skipped as already mapped: 20 records name 1,310,720 codes. ~keep
    let ranges: String = (0..20u32)
        .map(|i| format!("<{:08X}> <{:08X}> <0041>\n", i << 16, (i << 16) + 0xFFFF))
        .collect();

    CMAP_INSERT_CALLS.set(0);
    let cmap = parse_tounicode_cmap(format!("beginnotdefrange\n{ranges}endnotdefrange").as_bytes()).unwrap();

    assert_eq!(CMAP_INSERT_CALLS.get(), MAX_CMAP_CHAR_MAPPINGS);
    let last = u32::try_from(MAX_CMAP_CHAR_MAPPINGS - 1).unwrap();
    assert_eq!(cmap.get(&last).as_deref(), Some("A"));
    assert_eq!(cmap.get(&(last + 1)), None);
}

#[test]
fn should_share_one_budget_across_bfrange_and_notdefrange_sections() {
    // Each section alone stays under the cap; the ranges redefine the same codes, so the map never fills. ~keep
    // Destinations above U+FFFF: a range that walks the surrogate block is charged for codes it never inserts. ~keep
    let ranges = "<0000> <FFFF> <00010000>\n".repeat(10);
    let data = format!(
        "beginbfrange\n{ranges}endbfrange\nbeginbfrange\n{ranges}endbfrange\n\
         beginnotdefrange\n<00010000> <00010000> <0041>\nendnotdefrange"
    );

    CMAP_INSERT_CALLS.set(0);
    let cmap = parse_tounicode_cmap(data.as_bytes()).unwrap();

    assert_eq!(CMAP_INSERT_CALLS.get(), MAX_CMAP_CHAR_MAPPINGS);
    assert_eq!(cmap.get(&0x1_0000), None);
}

#[test]
fn should_stop_at_the_mapping_cap_between_entries_of_one_line() {
    // `bfchar` spends no range budget, so it can leave one free slot for a multi-entry `bfrange` line. ~keep
    let chars: String = (0..MAX_CMAP_CHAR_MAPPINGS - 1)
        .map(|code| format!("<{code:06X}> <0041>\n"))
        .collect();
    let data = format!(
        "beginbfchar\n{chars}endbfchar\n\
         beginbfrange\n<FFFFFF> <FFFFFF> <0042> <000000> <000000> <005A>\nendbfrange"
    );

    let cmap = parse_tounicode_cmap(data.as_bytes()).unwrap();

    assert_eq!(cmap.get(&0xFF_FFFF).as_deref(), Some("B"));
    assert_eq!(cmap.get(&0).as_deref(), Some("A"));
}

#[test]
fn should_map_nothing_for_a_malformed_long_bfrange_destination() {
    // A stray half code unit, and non-hex digits after two whole units. ~keep
    for data in [
        &b"beginbfrange\n<01> <01> <006600690>\nendbfrange"[..],
        b"beginbfrange\n<01> <01> <0000000041>\nendbfrange",
        b"beginbfrange\n<01> <01> <00660069GGGG>\nendbfrange",
        b"beginbfrange\n<00> <02> <D83D0041>\nendbfrange",
        b"beginbfrange\n<00> <02> <0041DE00>\nendbfrange",
    ] {
        let cmap = parse_tounicode_cmap(data).unwrap();
        assert!(cmap.is_empty(), "{}", String::from_utf8_lossy(data));
    }
}

#[test]
fn should_decode_a_long_zero_prefixed_bfrange_destination_as_code_units() {
    let cmap = parse_tounicode_cmap(b"beginbfrange\n<01> <01> <000000000041>\nendbfrange").unwrap();
    assert_eq!(cmap.get(&0x01).as_deref(), Some("\0\0A"));
}

#[test]
fn should_decode_an_eight_digit_surrogate_pair_destination() {
    let cmap = parse_tounicode_cmap(
        b"beginbfchar\n<01> <D835DF0C>\nendbfchar\n\
          beginbfrange\n<02> <03> <D835DF0C>\n<04> <04> [<D835DF0C>]\nendbfrange",
    )
    .unwrap();
    assert_eq!(cmap.get(&0x01).as_deref(), Some("\u{1D70C}"));
    assert_eq!(cmap.get(&0x02).as_deref(), Some("\u{1D70C}"));
    assert_eq!(cmap.get(&0x03).as_deref(), Some("\u{1D70D}"));
    assert_eq!(cmap.get(&0x04).as_deref(), Some("\u{1D70C}"));
}
