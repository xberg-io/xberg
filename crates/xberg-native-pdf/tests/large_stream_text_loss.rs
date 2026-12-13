//! End-to-end: the size of the linework around a page's text must not change the text a page
//! yields.
//!
//! Both fixtures here are shapes taken from real CAD/plan sheets, where
//! the stream is one long line of `cm`-scaled marked-content blocks:
//!
//!   * a marked-content block that scales the CTM between text objects: the
//!     scale must apply once to the text after it, not twice, or the text
//!     lands far outside the MediaBox where the off-page filter deletes it;
//!   * a sheet whose text lives in re-used Form XObjects, where `Do`
//!     invocations outnumber page-level `BT` blocks.
//!
//! Each is asserted against the same page built with less linework, so the
//! fixtures pin "the size of the surrounding linework must not matter" rather
//! than any particular extraction quality.

use xberg_native_pdf::PdfDocument;

const W: u32 = 2592;
const H: u32 = 1728;

/// `pad` bytes of vector linework, written without newlines exactly as CAD
/// exporters emit it.
fn linework(pad: usize) -> String {
    let mut s = String::new();
    let mut n = 0usize;
    while s.len() < pad {
        let x = (n * 7) % W as usize;
        let y = (n * 13) % H as usize;
        s.push_str(&format!("{x} {y} m {} {} l {} {} l S ", x + 5, y + 9, x + 11, y + 3));
        n += 1;
    }
    s
}

/// Assemble a one-page PDF from a content stream and an optional XObject
/// resource entry, with `forms` as extra stream objects starting at id 6.
fn one_page_pdf(content: &str, forms: &[(String, String)]) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::new();
    let last_id = 5 + forms.len();
    let mut off = vec![0usize; last_id];
    buf.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");

    let obj = |buf: &mut Vec<u8>, off: &mut Vec<usize>, id: usize, body: &str| {
        off[id - 1] = buf.len();
        buf.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
    };
    let stream_obj = |buf: &mut Vec<u8>, off: &mut Vec<usize>, id: usize, dict: &str, s: &str| {
        off[id - 1] = buf.len();
        buf.extend_from_slice(
            format!(
                "{id} 0 obj\n<< {dict} /Length {} >>\nstream\n{s}\nendstream\nendobj\n",
                s.len()
            )
            .as_bytes(),
        );
    };

    let xobject_res = if forms.is_empty() {
        String::new()
    } else {
        let entries: Vec<String> = forms
            .iter()
            .enumerate()
            .map(|(i, (name, _))| format!("/{name} {} 0 R", 6 + i))
            .collect();
        format!("/XObject << {} >>", entries.join(" "))
    };

    obj(&mut buf, &mut off, 1, "<< /Type /Catalog /Pages 2 0 R >>");
    obj(&mut buf, &mut off, 2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    obj(
        &mut buf,
        &mut off,
        3,
        &format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {W} {H}] \
             /Resources << /Font << /F1 5 0 R >> {xobject_res} >> /Contents 4 0 R >>"
        ),
    );
    stream_obj(&mut buf, &mut off, 4, "", content);
    obj(
        &mut buf,
        &mut off,
        5,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    );
    for (i, (_, body)) in forms.iter().enumerate() {
        stream_obj(
            &mut buf,
            &mut off,
            6 + i,
            "/Type /XObject /Subtype /Form /BBox [0 0 400 40] \
             /Resources << /Font << /F1 5 0 R >> >>",
            body,
        );
    }

    let xref = buf.len();
    buf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", last_id + 1).as_bytes());
    for o in off.iter() {
        buf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    buf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            last_id + 1
        )
        .as_bytes(),
    );
    buf
}

/// A marked-content block that scales the CTM between text objects: the shape
/// an AutoCAD sheet emits, drawing at `0.12` inside an `8.3333333` block.
fn scaled_marked_content_sheet(pad: usize) -> Vec<u8> {
    let mut c = linework(pad);
    c.push_str(
        "BT /F1 58.66 Tf 0 0.12 -0.12 0 663.36 978 Tm \
         (SCHEDULE OF FINISHES) Tj (GENERAL NOTES) Tj ET ",
    );
    c.push_str("/OC /MC7 BDC ");
    c.push_str("8.3333333 0 0 8.3333333 0 0 cm ");
    c.push_str("BT (A) Tj ET ");
    c.push_str("BT 0 0.12 -0.12 0 663.36 1077 Tm (TITLE BLOCK) Tj ET ");
    one_page_pdf(&c, &[])
}

/// A sheet whose text lives in re-used Form XObjects, invoked far more often
/// than the page stream begins a text object. `n_page_bt` page-level text
/// blocks stand in for a title block drawn directly on the sheet.
fn form_xobject_sheet_with_page_text(pad: usize, n_forms: usize, n_page_bt: usize) -> Vec<u8> {
    let forms: Vec<(String, String)> = (0..n_forms)
        .map(|i| {
            (
                format!("Fm{i}"),
                format!("BT /F1 12 Tf 10 10 Td (NOTE {i:03} GENERAL NOTES) Tj ET"),
            )
        })
        .collect();
    let mut c = linework(pad);
    for i in 0..n_page_bt {
        c.push_str(&format!(
            "BT /F1 14 Tf 100 {} Td (PAGE LEVEL TITLE {i:02}) Tj ET ",
            1600 - i * 20
        ));
    }
    for i in 0..n_forms {
        let x = 100 + (i % 5) * 450;
        let y = 1500 - (i / 5) * 60;
        c.push_str(&format!("q 1 0 0 1 {x} {y} cm /Fm{i} Do Q "));
    }
    one_page_pdf(&c, &forms)
}

fn form_xobject_sheet(pad: usize, n_forms: usize) -> Vec<u8> {
    form_xobject_sheet_with_page_text(pad, n_forms, 0)
}

fn text_of(pdf: Vec<u8>) -> String {
    PdfDocument::from_bytes(pdf)
        .expect("parse")
        .extract_text(0)
        .expect("extract_text")
}

fn words(s: &str) -> Vec<&str> {
    s.split_whitespace().collect()
}

#[test]
fn scaled_marked_content_survives_a_large_stream() {
    let small = text_of(scaled_marked_content_sheet(2_000));
    let big = text_of(scaled_marked_content_sheet(300_000));

    // The last text object is drawn after a bare `cm` that scales it off the
    // sheet, so it is legitimately absent from both — the fixture pins the two
    // against each other, not against a hand-written expectation.
    assert!(
        small.contains("SCHEDULE OF FINISHES"),
        "control fixture is wrong: small stream already loses text, got {small:?}"
    );
    assert_eq!(
        words(&small),
        words(&big),
        "linework padding alone changed the extracted text"
    );
}

#[test]
fn form_xobject_text_survives_a_large_stream() {
    let small = text_of(form_xobject_sheet(1_000, 60));
    let big = text_of(form_xobject_sheet(300_000, 60));

    assert!(
        small.contains("NOTE 000") && small.contains("NOTE 059"),
        "control fixture is wrong: small stream already loses text"
    );
    assert_eq!(
        words(&small),
        words(&big),
        "linework padding alone changed the extracted text"
    );
}

#[test]
fn page_level_text_does_not_mask_lost_form_text() {
    // A title block drawn on the sheet alongside blocks that carry the
    // schedules: the page returns *some* text either way, so only comparing
    // the two sizes catches the blocks going missing.
    let small = text_of(form_xobject_sheet_with_page_text(1_000, 60, 5));
    let big = text_of(form_xobject_sheet_with_page_text(300_000, 60, 5));

    assert!(
        small.contains("PAGE LEVEL TITLE 00") && small.contains("NOTE 059"),
        "control fixture is wrong: small stream already loses text"
    );
    assert_eq!(
        words(&small),
        words(&big),
        "linework padding alone changed the extracted text"
    );
}

/// A sheet that *declares* a Form XObject it never draws.
///
/// Text that a sheet never draws shows up as *more output*, which reads as recovered content, so a fixture is
/// needed in which the reader would pick up something it must not.
///
/// The out-of-scope match here is a form present in `/XObject` resources with
/// no `Do` that invokes it. A conformant reader paints only what the content
/// stream draws (ISO 32000-1 §8.10.1: the form is painted *by* the `Do`
/// operator), so its text must never appear. A reader that enumerated
/// resources instead of following the draw sequence would surface it, and
/// would look like a text-recovery improvement while doing so.
fn sheet_with_an_undrawn_form(pad: usize, n_drawn: usize) -> Vec<u8> {
    let mut forms: Vec<(String, String)> = (0..n_drawn)
        .map(|i| {
            (
                format!("Fm{i}"),
                format!("BT /F1 12 Tf 10 10 Td (NOTE {i:03} GENERAL NOTES) Tj ET"),
            )
        })
        .collect();
    // Declared in /XObject resources, never invoked by any `Do` below.
    forms.push((
        "FmGhost".to_string(),
        "BT /F1 12 Tf 10 10 Td (UNDRAWN GHOST) Tj ET".to_string(),
    ));

    let mut c = linework(pad);
    c.push_str("BT /F1 14 Tf 100 1600 Td (SHEET TITLE) Tj ET ");
    for i in 0..n_drawn {
        let x = 100 + (i % 5) * 450;
        let y = 1500 - (i / 5) * 60;
        c.push_str(&format!("q 1 0 0 1 {x} {y} cm /Fm{i} Do Q "));
    }
    one_page_pdf(&c, &forms)
}

#[test]
fn test_undrawn_form_is_not_collected_at_either_stream_size() {
    // 60 drawn forms against 1 page-level BT: many forms, few text objects on the page itself.
    let small = text_of(sheet_with_an_undrawn_form(2_000, 60));
    let big = text_of(sheet_with_an_undrawn_form(300_000, 60));

    // Control: the drawn content must be present, or the fixture proves nothing.
    assert!(
        small.contains("SHEET TITLE") && small.contains("NOTE 059"),
        "control fixture is wrong: drawn text missing from the small stream, got {small:?}"
    );
    assert!(
        big.contains("SHEET TITLE") && big.contains("NOTE 059"),
        "drawn text lost from the large stream, got {big:?}"
    );

    // The undrawn form stays out of both streams.
    assert!(
        !small.contains("UNDRAWN GHOST"),
        "text from a never-invoked form leaked into the small stream: {small:?}"
    );
    assert!(
        !big.contains("UNDRAWN GHOST"),
        "text from a never-invoked form leaked into the large stream: {big:?}"
    );

    assert_eq!(
        words(&small),
        words(&big),
        "linework padding alone changed the extracted text"
    );
}

/// The low-`Do`:`BT` case: a sheet with a single drawn form.
///
/// A `Do` must keep the `/Name` operand that precedes it. A `Do` read without its name invokes no form,
/// and every glyph the form draws is lost.
#[test]
fn test_single_drawn_form_survives_a_large_stream() {
    let small = text_of(sheet_with_an_undrawn_form(2_000, 1));
    let big = text_of(sheet_with_an_undrawn_form(300_000, 1));

    assert!(
        small.contains("SHEET TITLE") && small.contains("NOTE 000"),
        "control fixture is wrong: text missing from the small stream, got {small:?}"
    );
    assert!(
        big.contains("NOTE 000"),
        "single-form text lost from the large stream: {big:?}"
    );
    assert!(!big.contains("UNDRAWN GHOST"), "undrawn form leaked: {big:?}");
    assert_eq!(
        words(&small),
        words(&big),
        "linework padding alone changed the extracted text"
    );
}

/// A marked-content block whose `BDC`..`BT` window carries a `Q` with no
/// matching `q`. Plan sheets emit this when a layer's clip is released
/// mid-block: the enclosing save was opened further up the stream, or never,
/// and the restore lands inside the marked-content run.
///
/// The scale is set at the top level and is NOT re-established after the `Q`.
/// A `Q` with no save to pop leaves the scale in force, so the text still lands on the page. A reader that let the
/// `Q` discard the scale would draw the text at 1:1, outside the MediaBox, where the off-page filter deletes it.
fn unbalanced_restore_sheet(pad: usize) -> Vec<u8> {
    let mut c = linework(pad);
    // Sheet scale, set at the top level with no enclosing save.
    c.push_str("0.12 0 0 0.12 0 0 cm ");
    c.push_str("/OC /MC7 BDC ");
    // Clip released inside the block: BDC..BT now holds an unmatched `Q`.
    c.push_str("Q ");
    // Placed so it is on-page under the 0.12 sheet scale and far off-page
    // without it, so a lost scale loses the text.
    c.push_str(
        "BT /F1 58.66 Tf 1 0 0 1 10000 10000 Tm \
         (RELEASED CLIP NOTES) Tj ET ",
    );
    c.push_str("EMC ");
    one_page_pdf(&c, &[])
}

#[test]
fn text_after_an_unbalanced_restore_survives_a_large_stream() {
    let small = text_of(unbalanced_restore_sheet(1_000));
    let big = text_of(unbalanced_restore_sheet(300_000));
    // Control: the shape must extract from the small stream, or the
    // comparison below would pass on two identical failures.
    assert!(
        small.contains("RELEASED CLIP NOTES"),
        "control failed: the small page did not yield the text at all, so \
         this fixture cannot say anything about the large stream (got {small:?})"
    );
    assert_eq!(
        words(&small),
        words(&big),
        "linework padding alone changed the extracted text"
    );
}

/// An inherited `q` plus a scale, linework, then a marked-content block that
/// holds two text objects around a `Q` the block did not open. The restore
/// returns the scale to 1, so the second text at x=2000 is only on the page
/// after it. `restore` is the spelling of that `Q` operator.
fn inherited_restore_sheet(pad: usize, restore: &str) -> Vec<u8> {
    let mut c = String::from("q 2 0 0 2 0 0 cm ");
    c.push_str(&linework(pad));
    c.push_str("/Span BMC BT /F1 12 Tf 1 0 0 1 10 10 Tm (FIRST) Tj ET ");
    c.push_str(restore);
    c.push_str("BT /F1 12 Tf 1 0 0 1 2000 10 Tm (SECOND) Tj ET EMC");
    one_page_pdf(&c, &[])
}

fn assert_inherited_restore_survives(restore: &str) {
    let small = text_of(inherited_restore_sheet(1_000, restore));
    let big = text_of(inherited_restore_sheet(300_000, restore));
    assert!(
        small.contains("FIRST") && small.contains("SECOND"),
        "control failed: the small page lost text (got {small:?})"
    );
    assert_eq!(
        words(&small),
        words(&big),
        "a restore of an inherited save changed the text of the large stream"
    );
}

#[test]
fn nul_after_a_restore_is_a_token_boundary() {
    assert_inherited_restore_survives("Q\0 ");
}

#[test]
fn inline_image_payload_is_not_counted_as_a_graphics_state_save() {
    assert_inherited_restore_survives("BI /W 1 /H 1 /BPC 8 /CS /DeviceGray ID q EI Q ");
}

#[test]
fn spaced_restore_of_an_inherited_save_is_kept() {
    assert_inherited_restore_survives("Q ");
}

/// One word cut over two text objects, each inside a marked-content scope that opens `gap` bytes before it.
/// The words of invented text only. The second text object starts where the gap to the first is just under the
/// merge limit for spans of one font, so the two spans merge when their ids match and stay apart when they differ.
fn word_cut_over_two_scopes_sheet(pad: usize, gap: usize) -> Vec<u8> {
    let apart = "q Q ".repeat(gap / 4);
    let mut c = linework(pad);
    c.push_str(&format!(
        "/Span << /MCID 0 >> BDC {apart}BT /F1 12 Tf 1 0 0 1 100 100 Tm (Hel) Tj ET EMC "
    ));
    c.push_str(&format!(
        "/Span << /MCID 1 >> BDC {apart}BT /F1 12 Tf 1 0 0 1 120 100 Tm (lo) Tj ET EMC "
    ));
    one_page_pdf(&c, &[])
}

/// In a stream above 256 KiB a scope whose `BDC` stands more than 256 bytes before its text object gives its
/// spans no marked-content id, so the two spans of the word merge. Handing every scope to the extractor gives
/// the spans two ids, and spans with two ids do not merge.
#[test]
fn a_word_over_two_far_marked_content_scopes_stays_whole_in_a_large_stream() {
    let far = text_of(word_cut_over_two_scopes_sheet(300_000, 400));
    assert_eq!(words(&far), ["Hello"], "got {far:?}");
}

/// The scopes that stand next to their text still reach the extractor, so their spans keep their ids.
#[test]
fn a_word_over_two_near_marked_content_scopes_keeps_its_ids_in_a_large_stream() {
    let near = text_of(word_cut_over_two_scopes_sheet(300_000, 40));
    assert_eq!(words(&near), ["Hel", "lo"], "got {near:?}");
}

/// The sheet of `word_cut_over_two_scopes_sheet`, with `before` written between each `BDC` and its text object
/// and `inside` written inside the first text object.
fn word_cut_sheet_with(before: &str, inside: &str) -> Vec<u8> {
    let apart = "q Q ".repeat(100);
    let mut c = linework(300_000);
    c.push_str(&before.replace("{id}", "0").replace("{apart}", ""));
    c.push_str(&format!(
        "/Span << /MCID 0 >> BDC {apart}BT /F1 12 Tf 1 0 0 1 100 100 Tm (Hel) Tj {inside}ET EMC "
    ));
    c.push_str(&format!(
        "/Span << /MCID 1 >> BDC {apart}BT /F1 12 Tf 1 0 0 1 120 100 Tm (lo) Tj ET EMC "
    ));
    one_page_pdf(&c, &[])
}

/// A `Q` with no `q` before it, inside the range of a text object, makes the region reader pass every operator, so
/// the far scopes keep their ids too.
#[test]
fn an_unbalanced_restore_in_a_text_object_hands_over_every_scope_in_a_large_stream() {
    let text = text_of(word_cut_sheet_with("", "Q "));
    assert_eq!(words(&text), ["Hel", "lo"], "got {text:?}");
}

/// Forms that outnumber the text objects make the region reader pass every operator.
#[test]
fn forms_that_outnumber_text_objects_hand_over_every_scope_in_a_large_stream() {
    let text = text_of(word_cut_sheet_with(&"/Fx Do ".repeat(60), ""));
    assert_eq!(words(&text), ["Hel", "lo"], "got {text:?}");
}

/// A `Q` with no `q` between a `BDC` and its text object drops that `BDC` from the range, so the spans of the
/// scope carry no id and merge.
#[test]
fn an_unbalanced_restore_between_a_scope_and_its_text_drops_the_scope_id_in_a_large_stream() {
    let apart = "q Q ".repeat(10);
    let mut c = linework(300_000);
    c.push_str(&format!(
        "/Span << /MCID 0 >> BDC Q {apart}BT /F1 12 Tf 1 0 0 1 100 100 Tm (Hel) Tj ET EMC "
    ));
    c.push_str(&format!(
        "/Span << /MCID 1 >> BDC Q {apart}BT /F1 12 Tf 1 0 0 1 120 100 Tm (lo) Tj ET EMC "
    ));
    let text = text_of(one_page_pdf(&c, &[]));
    assert_eq!(words(&text), ["Hello"], "got {text:?}");
}

/// One text object of the word sheets, `(text)` shown at `x`.
fn word_text_object(text: &str, x: usize) -> String {
    format!("BT /F1 12 Tf 1 0 0 1 {x} 100 Tm ({text}) Tj ET ")
}

/// A scope whose `EMC` stands more than 256 bytes after its text object ends where the range of that text object
/// ends, so the text object after it carries no id.
#[test]
fn a_scope_without_a_near_end_closes_at_the_end_of_its_range_in_a_large_stream() {
    let mut c = linework(300_000);
    c.push_str("/Span << /MCID 0 >> BDC ");
    c.push_str(&word_text_object("Hel", 100));
    c.push_str(&"q Q ".repeat(100));
    c.push_str(&word_text_object("lo", 120));
    c.push_str("EMC ");
    let text = text_of(one_page_pdf(&c, &[]));
    assert_eq!(words(&text), ["Hel", "lo"], "got {text:?}");
}

/// The range of the first text object ends at its `ET` (no `EMC` within 256 bytes), and the range of the second
/// reaches back to the same `BDC`. The two ranges overlap and form one, so the scope stays open between the text
/// objects and both spans carry its id.
#[test]
fn overlapping_ranges_of_one_scope_form_one_range_in_a_large_stream() {
    let mut c = linework(300_000);
    c.push_str("/Span << /MCID 0 >> BDC ");
    c.push_str(&word_text_object("Hel", 100));
    c.push_str(&"q Q ".repeat(32));
    c.push_str(&word_text_object("lo", 120));
    c.push_str(&"q Q ".repeat(32));
    c.push_str("EMC ");
    let text = text_of(one_page_pdf(&c, &[]));
    assert_eq!(words(&text), ["Hello"], "got {text:?}");
}
