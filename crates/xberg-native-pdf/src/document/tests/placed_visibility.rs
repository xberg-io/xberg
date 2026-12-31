//! Text inside a `/PlacedPDF` region prints when the page shows it. A glyph does not show when its
//! centre is outside a clip path, or when the box of a later paint holds it. ~keep

use super::super::extract_api::page_span_interpretations;
use super::super::*;
use super::common::*;
use crate::limits::ResourceLimits;

const HIDDEN: &str = "Quartz target sentence";

/// Ten lines of different words, at the left of the page. A region with them is small, so the first
/// read rejects it and the read by visibility judges it.
fn body() -> String {
    let lines: Vec<String> = (0..10)
        .map(|i| format!("Paragraph line number {i} of the placed body text"))
        .collect();
    text_lines_stream(&lines, 20, 780)
}

fn target_at(y: i32) -> String {
    text_lines_stream(&[HIDDEN.to_string()], 20, y)
}

fn placed(content: &str) -> String {
    format!("/PlacedPDF /MC0 BDC\n{content}EMC\n")
}

/// Open a document as the reader of the added placed text does.
fn open(pdf: Vec<u8>) -> PdfDocument {
    let doc = PdfDocument::from_bytes(pdf).expect("parse pdf");
    doc.placed_text_by_visibility.store(true, Ordering::Relaxed);
    doc
}

/// The text of a one-page document.
fn text_of(pdf: Vec<u8>) -> String {
    open(pdf).extract_text(0).unwrap()
}

fn page(stream: &str, resources_extra: &str) -> String {
    text_of(build_pages_pdf(&[("[0 0 600 800]", stream)], &[], "", resources_extra))
}

#[track_caller]
fn assert_count(text: &str, needle: &str, count: usize) {
    assert_eq!(text.matches(needle).count(), count, "{text:?}");
}

#[test]
fn a_short_placed_label_that_the_page_shows_is_printed() {
    let out = page(&placed(&target_at(300)), "");
    assert_count(&out, HIDDEN, 1);
}

/// The page shows two copies, so the placed one is added to the one of the page.
#[test]
fn a_visible_second_copy_is_added() {
    let stream = format!("{}{}", target_at(400), placed(&target_at(391)));
    assert_count(
        &added(build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "")),
        HIDDEN,
        1,
    );
}

#[test]
fn a_copy_at_the_same_place_is_not_added() {
    let stream = format!("{}{}", target_at(400), placed(&target_at(400)));
    assert_count(
        &added(build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "")),
        HIDDEN,
        0,
    );
}

#[test]
fn placed_text_outside_the_clip_box_is_not_printed() {
    let clipped = format!("q 0 200 600 600 re W n\n{}{}Q\n", body(), target_at(100));
    let out = page(&placed(&clipped), "");
    assert_count(&out, HIDDEN, 0);
    assert_count(&out, "number 7 of", 1);
}

#[test]
fn placed_text_under_a_later_opaque_fill_is_not_printed() {
    let covered = format!("{}{}1 g 0 80 600 40 re f\n", body(), target_at(100));
    let out = page(&placed(&covered), "");
    assert_count(&out, HIDDEN, 0);
    assert_count(&out, "number 7 of", 1);
}

#[test]
fn a_fill_painted_before_the_text_hides_nothing() {
    let filled = format!("1 g 0 80 600 40 re f 0 g\n{}", target_at(100));
    assert_count(&page(&placed(&filled), ""), HIDDEN, 1);
}

/// The target line has its baseline at 100, so its glyph centres are at 103. Each later opaque paint over
/// them keeps the line out, and so does a picture or a shading.
#[test]
fn placed_text_under_a_later_paint_is_not_added() {
    let resources = "/ExtGState << /Half << /ca 0.5 >> /Multiply << /BM /Multiply >> /Wide << /LW 40 >> >> \
                     /ColorSpace << /None [/Separation /None /DeviceGray \
                     << /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>] >>";
    for paint in [
        // Fills of any colour and transparency. ~keep
        "/Missing gs 1 g 0 80 600 40 re f",
        "/Pattern cs /P1 scn 0 80 600 40 re f",
        "/None cs 1 scn 0 80 600 40 re f",
        "/OC /Layer BDC 1 g 0 80 600 40 re f EMC",
        // Outlines that are not one box. ~keep
        "1 g 0 80 m 0 140 600 140 600 80 c h f",
        "1 g 0 80 600 23 re f 0 103 600 20 re f",
        "1 g 0 80 100 40 re 100 80 500 40 re f",
        // Strokes: thick, set thick by a graphics state, and each way to close a path. ~keep
        "1 G 40 w 0 103 m 600 103 l S",
        "/Wide gs 1 G 0 90 m 600 90 l S",
        "1 G 40 w 0 90 600 1 re S",
        // A stroke counts by the stroke alpha, not by the fill alpha. ~keep
        "/Half gs 1 G 40 w 0 103 m 600 103 l S",
        // Only the closing side passes through the line. ~keep
        "1 G 0 103 m 0 400 l 600 400 l 600 103 l h S",
        "1 G 0 103 m 0 400 l 600 400 l 600 103 l s",
        "1 G 40 w 0 90 m 200 90 400 90 600 90 c S",
        // A width counts by the matrix. ~keep
        "q 20 0 0 20 0 0 cm 1 G 2 w 0 4.5 m 30 4.5 l S Q",
        // A picture and a shading. ~keep
        "q 600 0 0 40 0 80 cm BI /W 1 /H 1 /CS /G /BPC 8 ID \u{80}\nEI Q",
        "/Sh0 sh",
    ] {
        let covered = format!("{}{paint}\n", target_at(100));
        let out = page(&placed(&covered), resources);
        assert_eq!(out.matches(HIDDEN).count(), 0, "{paint}");
    }
}

/// A see-through paint, a path that does not reach most of a word, and a thin line through a word
/// leave the word. ~keep
#[test]
fn placed_text_that_a_later_paint_does_not_take_out_is_added() {
    let resources = "/ExtGState << /Half << /ca 0.5 >> /Multiply << /BM /Multiply >> \
                     /Array << /BM [/Multiply] >> /Thin << /CA 0.5 >> >>";
    for paint in [
        "/Half gs 1 1 0 rg 0 80 600 40 re f",
        "/Multiply gs 1 1 0 rg 0 80 600 40 re f",
        "/Array gs 1 1 0 rg 0 80 600 40 re f",
        "1 g 0 80 m 600 80 l 600 120 l h f",
        "1 g 0 80 600 40 re 15 85 500 30 re f*",
        "q 0.7071 0.7071 -0.7071 0.7071 161 90 cm 1 g 0 0 200 200 re f Q",
        "1 G 0 60 m 0 140 600 140 600 60 c S",
        "/Thin gs 1 G 40 w 0 103 m 600 103 l S",
    ] {
        let covered = format!("{}{paint}\n", target_at(100));
        let out = page(&placed(&covered), resources);
        assert_eq!(out.matches(HIDDEN).count(), 1, "{paint}: {out:?}");
    }
}

/// A picture that an XObject draws covers as an inline picture does, also when the page draws the same
/// picture at the same place before the text.
#[test]
fn placed_text_under_a_picture_that_is_drawn_twice_is_not_added() {
    let picture = "q 600 0 0 40 0 80 cm /Im Do Q\n";
    let content = placed(&format!("{}{}{picture}", body(), target_at(100)));
    for stream in [content.clone(), format!("{picture}{content}")] {
        let pdf = pdf_from_objects(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 6 0 R \
             /Resources << /Font << /F1 3 0 R >> /XObject << /Im 5 0 R >> >> >>"
                .to_string(),
            "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 \
             /Length 1 >>\nstream\nA\nendstream"
                .to_string(),
            format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        ]);
        assert_count(&added(pdf), HIDDEN, 0);
    }
}

const FORM_FILL: &str = "1 g 0 80 500 40 re f\n";

#[test]
fn repeated_form_fill_uses_the_current_paint_order_and_opacity() {
    let resources = "/ExtGState << /Half << /ca 0.5 >> >>";
    for (after_label, expected) in [("", 1), ("/Fm Do\n", 0), ("q /Half gs /Fm Do Q\n", 1)] {
        let stream = format!("/Fm Do\n{}{after_label}", placed(&target_at(100)));
        let pdf = build_pages_pdf(
            &[("[0 0 600 800]", &stream)],
            &[("Fm", "[0 0 600 800]", FORM_FILL)],
            "",
            resources,
        );
        assert_count(&text_of(pdf), HIDDEN, expected);
    }
}

#[test]
fn repeated_form_with_text_keeps_its_label_once() {
    let form = format!("{FORM_FILL}0 g\n{}", target_at(100));
    let stream = placed("/Fm Do\n/Fm Do\n");
    let pdf = build_forms_pdf(&stream, &[("Fm", "[0 0 600 800]", &form)]);
    assert_count(&text_of(pdf), HIDDEN, 1);
}

#[test]
fn repeated_text_form_respects_paint_on_both_sides_of_the_show() {
    let intervening = "Intervening separate label";
    let label = target_at(100);
    let other = text_lines_stream(&[intervening.to_string()], 20, 100);
    for (form, expected_label) in [
        (format!("{FORM_FILL}0 g\n{label}"), 1),
        (format!("{label}{FORM_FILL}"), 0),
    ] {
        let stream = format!("{}{}", body(), placed(&format!("/Fm Do\n{other}/Fm Do\n")));
        let pdf = build_forms_pdf(&stream, &[("Fm", "[0 0 600 800]", &form)]);
        let text = text_of(pdf);
        assert_count(&text, HIDDEN, expected_label);
        assert_count(&text, intervening, 0);
    }
}

#[test]
fn a_repeated_form_replays_disjoint_fragments_at_the_show_order() {
    let form = "1 g 0 0 30 40 re f 0 g BT /F1 10 Tf 1 0 0 1 20 10 Tm (ABCD) Tj ET";
    for (last_draw, expected_intervening) in [("", 1), ("/Fm Do\n", 0)] {
        let stream = format!(
            "{}{}",
            body(),
            placed(&format!("/Fm Do\nBT /F1 10 Tf 1 0 0 1 5 10 Tm (X) Tj ET\n{last_draw}"))
        );
        let pdf = pdf_from_objects(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [5 0 R] /Count 1 >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding \
             /FirstChar 65 /LastChar 68 /Widths [600 2400 -2400 600] >>"
                .to_string(),
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 30 40] \
                 /Resources << /Font << /F1 3 0 R >> >> /Length {} >>\nstream\n{form}\nendstream",
                form.len()
            ),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 6 0 R \
             /Resources << /Font << /F1 7 0 R >> /XObject << /Fm 4 0 R >> >> >>"
                .to_string(),
            format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        ]);
        let text = text_of(pdf);
        assert_count(&text, "X", expected_intervening);
        let mut letters: Vec<_> = text.chars().filter(|&c| matches!(c, 'A' | 'B' | 'C' | 'D')).collect();
        letters.sort_unstable();
        assert_eq!(letters, ['A', 'D'], "{text:?}");
    }
}

#[test]
fn a_clipped_or_transparent_form_redraw_does_not_cover_intervening_text() {
    let intervening = "Label painted between Form draws";
    let between = text_lines_stream(&[intervening.to_string()], 20, 100);
    let form = format!("{FORM_FILL}0 g\n{}", target_at(100));
    let resources = "/ExtGState << /Off << /ca 0 /CA 0 >> >>";
    for hidden_draw in ["q 0 400 600 400 re W n /Fm Do Q\n", "q /Off gs /Fm Do Q\n"] {
        let stream = format!("{}{}", body(), placed(&format!("/Fm Do\n{between}{hidden_draw}")));
        let pdf = build_pages_pdf(
            &[("[0 0 600 800]", &stream)],
            &[("Fm", "[0 0 600 800]", &form)],
            "",
            resources,
        );
        let text = text_of(pdf);
        assert_count(&text, HIDDEN, 1);
        assert_count(&text, intervening, 1);
    }
}

#[test]
fn a_text_form_at_a_different_placement_remains_independent() {
    let form = format!("{FORM_FILL}0 g\n{}", target_at(100));
    let mut second_y = None;
    for (cover_first, expected) in [("", 2), ("1 g 0 80 500 40 re f\n", 1)] {
        let stream = format!(
            "{}{}",
            body(),
            placed(&format!("/Fm Do\n{cover_first}q 1 0 0 1 0 300 cm /Fm Do Q\n"))
        );
        let pdf = build_forms_pdf(&stream, &[("Fm", "[0 0 600 800]", &form)]);
        let spans = open(pdf)
            .extract_spans_with_reading_order(0, ReadingOrder::TopToBottom)
            .unwrap();
        let mut positions: Vec<_> = spans
            .iter()
            .filter(|span| span.text.contains(HIDDEN))
            .map(|span| span.bbox.y)
            .collect();
        positions.sort_by(f32::total_cmp);
        assert_eq!(positions.len(), expected, "{spans:?}");
        if expected == 2 {
            assert!((positions[1] - positions[0]).abs() > 250.0, "{positions:?}");
            second_y = Some(positions[1]);
        } else {
            assert_eq!(Some(positions[0]), second_y);
        }
    }
}

#[test]
fn repeated_text_form_keeps_each_show_on_its_own_side_of_a_fill() {
    let later = "Label painted after fill";
    let intervening = "Label painted between Form draws";
    let after_fill = text_lines_stream(&[later.to_string()], 20, 100);
    let between_draws = text_lines_stream(&[intervening.to_string()], 20, 100);
    let form = format!("{}{FORM_FILL}0 g\n{after_fill}", target_at(100));
    let stream = format!("{}{}", body(), placed(&format!("/Fm Do\n{between_draws}/Fm Do\n")));
    let pdf = build_forms_pdf(&stream, &[("Fm", "[0 0 600 800]", &form)]);
    for (limit, expected_intervening) in [(4096, 1), (8192, 0)] {
        let limits = ResourceLimits::default().with_max_form_content_bytes(limit);
        let doc = PdfDocument::from_bytes_with_limits(pdf.clone(), limits).unwrap();
        doc.placed_text_by_visibility.store(true, Ordering::Relaxed);
        let text = doc.extract_text(0).unwrap();
        assert_count(&text, HIDDEN, 0);
        assert_count(&text, later, 1);
        assert_count(&text, intervening, expected_intervening);
        assert_eq!(
            doc.structured_warnings()
                .iter()
                .any(|warning| warning.message.contains("Form XObject content limit")),
            limit == 4096,
        );
    }
}

#[test]
fn repeated_form_fill_is_charged_as_another_walk() {
    let stream = format!("/Fm Do\n{}/Fm Do\n", placed(&target_at(100)));
    let pdf = build_forms_pdf(&stream, &[("Fm", "[0 0 600 800]", FORM_FILL)]);
    for (limit, expected) in [(4096, 1), (8192, 0)] {
        let limits = ResourceLimits::default().with_max_form_content_bytes(limit);
        let doc = PdfDocument::from_bytes_with_limits(pdf.clone(), limits).unwrap();
        doc.placed_text_by_visibility.store(true, Ordering::Relaxed);
        assert_count(&doc.extract_text(0).unwrap(), HIDDEN, expected);
        assert_eq!(
            doc.structured_warnings()
                .iter()
                .any(|warning| warning.message.contains("Form XObject content limit")),
            limit == 4096,
        );
    }
}

/// A paint whose box does not hold a glyph centre leaves the glyph, and so does a paint before it.
#[test]
fn placed_text_that_no_later_paint_reaches_is_added() {
    for paint in [
        // An underline, a bar under the centres and a bar above them. ~keep
        "0 98 m 600 98 l S",
        "1 g 0 80 600 22 re f",
        "1 g 0 104 600 40 re f",
        // A box that only strokes its outline paints nothing in its middle. ~keep
        "0 80 600 40 re S",
        "0 80 m 600 80 l 600 120 l 0 120 l h S",
        // A curve far from the line. ~keep
        "1 g 0 400 m 0 500 600 500 600 400 c f",
        // A picture and a line without area paint nothing. ~keep
        "q 600 0 0 0 0 103 cm BI /W 1 /H 1 /CS /G /BPC 8 ID \u{80}\nEI Q",
        "0 w 0 103 m 600 103 l S",
        // A path that only clips or ends paints nothing. ~keep
        "0 80 600 40 re n",
    ] {
        let marked = format!("{}{paint}\n", target_at(100));
        assert_eq!(page(&placed(&marked), "").matches(HIDDEN).count(), 1, "{paint}");
    }
    let before = format!("1 g 0 80 600 40 re f 0 g\n{}", target_at(100));
    assert_count(&page(&placed(&before), ""), HIDDEN, 1);
}

#[test]
fn invisible_placed_text_is_not_added() {
    for mode in [3, 7] {
        let layer = format!("{mode} Tr\n{}0 Tr\n", target_at(100));
        let stream = format!("{}{}", body(), placed(&layer));
        assert_count(
            &added(build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "")),
            HIDDEN,
            0,
        );
    }
}

#[test]
fn a_clip_inside_a_form_with_its_own_placed_tag_applies() {
    let form = placed(&format!("q 0 200 600 600 re W n\n{}{}Q\n", body(), target_at(100)));
    let pdf = build_forms_pdf("/Fm0 Do\n", &[("Fm0", "[0 0 600 800]", &form)]);
    let out = text_of(pdf);
    assert_count(&out, HIDDEN, 0);
    assert_count(&out, "number 7 of", 1);
}

#[test]
fn a_hidden_second_copy_is_not_added() {
    let hidden = format!("q 0 200 600 600 re W n\n{}Q\n", target_at(100));
    let stream = format!("{}{}", target_at(400), placed(&hidden));
    assert_count(
        &added(build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "")),
        HIDDEN,
        0,
    );
}

/// One line of `HIDDEN` at a place between whole points.
fn at(x: f32, y: f32) -> String {
    format!("BT /F1 10 Tf 1 0 0 1 {x} {y} Tm ({HIDDEN}) Tj ET\n")
}

/// A person sees one text in a shadow or a false bold, so the text prints once, whether the second
/// copy lies over the page's own text or both copies are placed.
#[test]
fn a_placed_shadow_or_false_bold_is_printed_once() {
    for (x, y) in [(20.3, 400.0), (21.0, 399.0), (22.0, 399.0)] {
        let over_the_page = format!("{}{}", at(20.0, 400.0), placed(&at(x, y)));
        let pdf = build_pages_pdf(&[("[0 0 600 800]", &over_the_page)], &[], "", "");
        assert_count(&added(pdf), HIDDEN, 0);
        let inside_the_region = page(&placed(&format!("{}{}", at(20.0, 400.0), at(x, y))), "");
        assert_count(&inside_the_region, HIDDEN, 1);
    }
}

#[test]
fn a_large_upright_placed_shadow_is_not_added() {
    fn word(y: f32, size: u32, split: bool) -> String {
        use std::fmt::Write;
        if !split {
            return format!("BT /F1 {size} Tf 60 {y} Td (HARBOUR) Tj ET\n");
        }
        let mut line = String::new();
        let mut x = 60.0;
        for (letter, width) in "HARBOUR".chars().zip([722, 667, 722, 667, 778, 722, 722]) {
            writeln!(line, "BT /F1 {size} Tf {x:.3} {y} Td ({letter}) Tj ET").unwrap();
            x += width as f32 * size as f32 / 1_000.0;
        }
        line
    }

    for (size, offset, split, additions) in [
        (30, 2.0, false, 0),
        (48, 2.4, true, 0),
        (30, 1.0, false, 0),
        (10, 1.0, false, 0),
        (10, 2.0, false, 1),
        (30, 5.5, false, 1),
        (48, 7.2, true, 1),
    ] {
        let stream = format!(
            "{}{}{}",
            body(),
            word(300.0, size, split),
            placed(&word(300.0 + offset, size, split))
        );
        let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
        assert_count(&added(pdf), "HARBOUR", additions);
    }
}

#[test]
fn a_split_near_level_placed_copy_uses_its_drawn_baseline() {
    use std::fmt::Write as _;

    const COS: f32 = 0.9962;
    const SIN: f32 = 0.0872;
    let ordinary = "BT /F1 10 Tf 0.9962 0.0872 -0.0872 0.9962 20 400 Tm (LIGHTHOUSE KEEPERS) Tj ET\n";
    // Helvetica advances for the two words, including the space that has no separate draw.
    let advances = [
        5.56, 2.78, 7.78, 7.22, 6.11, 7.22, 7.78, 7.22, 6.67, 6.67, 2.78, 6.67, 6.67, 6.67, 6.67, 6.67, 7.22, 6.67,
    ];
    for (across, expected) in [(0.0, 0), (3.0, 1)] {
        let mut line = "BT /F1 10 Tf\n".to_string();
        let mut along = 0.0;
        for (c, width) in "LIGHTHOUSE KEEPERS".chars().zip(advances) {
            if c != ' ' {
                let x = 20.0 + along * COS - across * SIN;
                let y = 400.0 + along * SIN + across * COS;
                writeln!(line, "0.9962 0.0872 -0.0872 0.9962 {x:.4} {y:.4} Tm ({c}) Tj").unwrap();
            }
            along += width;
        }
        line.push_str("ET\n");
        assert_count(&added_after(ordinary, &line), "KEEPERS", expected);
    }
}

#[test]
fn quarter_turn_shadows_use_signed_along_and_across_distances() {
    fn word(text: &str, sign: i32, x: f32, y: f32) -> String {
        format!("BT /F1 10 Tf 0 {sign} {} 0 {x} {y} Tm ({text}) Tj ET\n", -sign)
    }

    for sign in [1, -1] {
        for (text, along, across, additions) in [
            ("Ho", 0.8, 0.0, 0),
            ("Ho", 1.5, 0.0, 0),
            ("Ho", 4.25, 0.0, 1),
            // Both rows must survive the ordinary shown reader first.
            ("Ho", 0.0, 3.0, 1),
            ("HARBOUR", 1.5, 0.0, 0),
        ] {
            let stream = format!(
                "{}{}{}",
                body(),
                word(text, sign, 500.0, 300.0),
                placed(&word(text, sign, 500.0 + across, 300.0 + sign as f32 * along))
            );
            let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
            let output = added(pdf);
            assert_eq!(
                output.matches(text).count(),
                additions,
                "sign={sign} text={text} along={along} across={across}: {output:?}"
            );
        }
    }
}

#[test]
fn a_quarter_turn_latin_copy_can_match_a_mixed_script_line() {
    let cmap = concat!(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n",
        "1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
        "3 beginbfrange\n<0020> <0020> <0020>\n<0041> <005A> <0041>\n<05D0> <05D2> <05D0>\n",
        "endbfrange\nendcmap end end"
    );
    let latin = "0041004C005000480041";
    for (x, y, sign, expected) in [(500.0, 301.5, 1, 0), (503.0, 300.0, 1, 1), (500.0, 300.0, -1, 1)] {
        let original = format!("BT /F2 10 Tf 0 1 -1 0 500 300 Tm <{latin}002005D005D105D2> Tj ET\n");
        let copy = placed(&format!(
            "BT /F2 10 Tf 0 {sign} {} 0 {x} {y} Tm <{latin}> Tj ET\n",
            -sign
        ));
        let content = format!("{}{original}{copy}", body());
        let pdf = pdf_from_objects(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources \
             << /Font << /F1 5 0 R /F2 6 0 R >> /Properties << /MC0 << >> >> >> >>"
                .to_owned(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
            "<< /Type /Font /Subtype /Type0 /BaseFont /Mixed /Encoding /Identity-H \
             /DescendantFonts [7 0 R] /ToUnicode 8 0 R >>"
                .to_owned(),
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Mixed /DW 600 /CIDSystemInfo \
             << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>"
                .to_owned(),
            format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()),
        ]);
        assert_count(&added(pdf), "ALPHA", expected);
    }
}

/// A form loses the characters outside its `/BBox`. The characters after it keep their own clip. ~keep
#[test]
fn placed_text_after_a_clipped_form_is_printed() {
    let stray = "BT /F1 10 Tf 1 0 0 1 400 700 Tm (Stray marks of another page) Tj ET\n";
    let stream = format!("{}{}", placed("/Fm Do\n"), placed(&target_at(300)));
    let out = text_of(build_forms_pdf(&stream, &[("Fm", "[0 0 200 200]", stray)]));
    assert_count(&out, HIDDEN, 1);
    assert_count(&out, "Stray", 0);
}

/// A fill in a form that names a layer counts as any fill does. ~keep
#[test]
fn placed_text_under_a_fill_in_a_form_with_a_layer_is_not_printed() {
    let stream = placed(&format!("{}/Fm Do\n", target_at(100)));
    // A form with no text is not walked, so the cover also draws a word. ~keep
    let cover = "1 g 10 80 500 60 re f\nBT /F1 10 Tf 20 300 Td (note) Tj ET\n";
    let out = text_of(build_forms_pdf(&stream, &[("Fm", "[0 0 600 800] /OC 5 0 R", cover)]));
    assert_count(&out, HIDDEN, 0);
}

/// A placed copy at the same place as the first prints once inside a figure form. ~keep
#[test]
fn a_same_place_copy_in_a_figure_form_prints_once() {
    let content = format!("{}{}", target_at(20), target_at(20));
    let form = [("Fm", "[0 0 200 300]", content.as_str())];
    assert_count(&text_of(build_forms_pdf(&placed("/Fm Do\n"), &form)), HIDDEN, 1);
}

/// A page-sized form clips no text of the page, so it clips no placed text either. ~keep
#[test]
fn placed_text_outside_the_box_of_a_page_sized_form_is_printed() {
    let above = text_lines_stream(&["Above the box".to_string()], 20, 700);
    let content = format!("{}{above}", target_at(100));
    let form = [("Fm", "[0 0 600 500]", content.as_str())];
    let out = text_of(build_forms_pdf(&placed("/Fm Do\n"), &form));
    assert_count(&out, HIDDEN, 1);
    assert_count(&out, "Above the box", 1);
}

/// Two words of capitals that the body does not hold. ~keep
const SPLIT: &str = "OOOOOOO ZZZZZZZ";

/// The capitals `O` and `Z` that the text holds. ~keep
#[track_caller]
fn assert_first_word_only(text: &str) {
    let count = |letter: char| text.chars().filter(|c| *c == letter).count();
    assert_eq!((count('O'), count('Z')), (7, 0), "{text:?}");
}

/// A clip cuts a turned line between two glyphs, where the glyphs lie on the page. ~keep
#[test]
fn a_clip_cuts_a_turned_placed_line_by_glyph() {
    let line = format!("BT /F1 10 Tf 0 1 -1 0 500 200 Tm ({SPLIT}) Tj ET\n");
    let clipped = format!("{}q 0 0 612 256 re W n\n{line}Q\n", body());
    assert_first_word_only(&page(&placed(&clipped), ""));
}

/// A fill over the second word of a line leaves the first word. ~keep
#[test]
fn a_fill_over_a_part_of_a_placed_line_hides_that_part_only() {
    let line = text_lines_stream(&[SPLIT.to_string()], 20, 100);
    let covered = format!("{}{line}1 g 76 80 300 40 re f\n", body());
    assert_first_word_only(&page(&placed(&covered), ""));
}

/// A turned line in a flipped page lies inside the clip of its own place. ~keep
/// A marked visual-order run must be judged at the drawn glyph positions before
/// the surviving glyphs are repaired into logical order. ~keep
#[test]
fn a_clip_on_reversed_chars_uses_the_original_glyph_positions() {
    use super::pdf_fixtures::build_catalog_test_pdf;

    let mut shows = String::new();
    for (index, code) in (b'A'..=b'I').enumerate() {
        let x = 100 + index * 6;
        // A scope boundary flushes each individually positioned show.
        shows.push_str(&format!("/Span BMC 1 0 0 1 {x} 100 Tm <{code:02X}> Tj EMC\n"));
    }
    let stream = format!(
        "{}q 130 90 100 30 re W n\n/PlacedPDF /MC0 BDC BT /F1 10 Tf /ReversedChars BMC\n         {shows}EMC ET EMC Q\n",
        body().replace("/F1", "/F2"),
    );
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n        1 begincodespacerange <00> <FF> endcodespacerange\n        9 beginbfchar <41> <05D3> <42> <05D2> <43> <05D1> <44> <05D0> <45> <0020>\n        <46> <05D7> <47> <05D6> <48> <05D5> <49> <05D4> endbfchar\n        endcmap CMapName currentdict /CMap defineresource pop end end";
    let content = format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len());
    let unicode = format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len());
    let pdf = build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &[
            (3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 7 0 R >> >> >>"),
            (4, content.as_bytes()),
            (5, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FirstChar 65 /LastChar 73 /Widths [500 500 500 500 500 500 500 500 500] /ToUnicode 6 0 R >>"),
            (6, unicode.as_bytes()),
            (7, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"),
        ],
    );
    let text = text_of(pdf);
    assert!(text.contains("הוזח"), "{text:?}");
    assert!(!text.contains("אבגד"), "{text:?}");
}

#[test]
fn a_turned_line_in_a_flipped_page_inside_the_clip_is_printed() {
    let line = format!("BT /F1 10 Tf 0 -1 -1 0 500 592 Tm ({HIDDEN}) Tj ET\n");
    let clipped = format!("q 480 180 60 400 re W n\n1 0 0 -1 0 792 cm\n{line}Q\n");
    assert_count(&page(&placed(&clipped), ""), HIDDEN, 1);
}

/// A mirrored line runs to the left of its start, here outside the clip. ~keep
#[test]
fn a_mirrored_placed_line_outside_the_clip_is_not_printed() {
    let line = format!("BT /F1 10 Tf -1 0 0 1 400 300 Tm ({HIDDEN}) Tj ET\n");
    let clipped = format!("{}q 410 200 100 200 re W n\n{line}Q\n", body());
    assert_count(&page(&placed(&clipped), ""), HIDDEN, 0);
}

/// The page sets the alpha, so the fill inside a form that alone has the tag is see-through. ~keep
#[test]
fn a_fill_in_a_form_under_a_page_alpha_hides_nothing() {
    let form = placed(&format!("{}{}1 g 10 80 500 60 re f\n", body(), target_at(100)));
    let forms = [("Fm0", "[0 0 600 800]", form.as_str())];
    let pdf = build_pages_pdf(
        &[("[0 0 600 800]", "q /Gs gs /Fm0 Do Q\n")],
        &forms,
        "",
        "/ExtGState << /Gs << /ca 0.3 >> >>",
    );
    assert_count(&text_of(pdf), HIDDEN, 1);
}

/// A fill covers what lies inside its path, so text in the notch of a shape shows. ~keep
#[test]
fn placed_text_in_the_notch_of_a_filled_shape_is_printed() {
    let shape = "1 g 10 80 m 200 80 l 200 140 l 180 140 l 180 92 l 15 92 l 15 140 l 10 140 l f\n";
    let content = format!("{}{shape}", target_at(100));
    assert_count(&page(&placed(&content), ""), HIDDEN, 1);
}

/// The page clips a form whose own content holds the only placed tag. ~keep
#[test]
fn a_page_clip_applies_to_a_form_that_alone_holds_the_placed_tag() {
    let form = placed(&format!("{}{}", body(), target_at(100)));
    let stream = "q 0 200 600 600 re W n\n/Fm0 Do\nQ\n";
    let out = text_of(build_forms_pdf(stream, &[("Fm0", "[0 0 600 800]", &form)]));
    assert_count(&out, "number 7 of", 1);
    assert_count(&out, HIDDEN, 0);
}

/// The page covers a form whose own content holds the only placed tag. ~keep
#[test]
fn a_page_fill_applies_to_a_form_that_alone_holds_the_placed_tag() {
    let form = placed(&format!("{}{}", body(), target_at(100)));
    let stream = "/Fm0 Do\n1 g 10 80 500 60 re f\n";
    let out = text_of(build_forms_pdf(stream, &[("Fm0", "[0 0 600 800]", &form)]));
    assert_count(&out, "number 7 of", 1);
    assert_count(&out, HIDDEN, 0);
}

/// Overprint without ink may leave the text to see. The fill still counts. ~keep
#[test]
fn placed_text_under_an_overprinted_fill_is_not_printed() {
    let states = "/ExtGState << /GS0 << /op true /OPM 1 >> >>";
    let content = format!("{}/GS0 gs 0 0 0 0 k 10 80 500 60 re f\n", target_at(100));
    assert_count(&page(&placed(&content), states), HIDDEN, 0);
}

/// The page covers a form inside a form, and only the inner form holds the placed tag. The outer form
/// also names itself. ~keep
#[test]
fn a_page_fill_applies_to_a_nested_form_that_alone_holds_the_placed_tag() {
    let form = |xobjects: &str, stream: &str| {
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 600 800] /Resources << /Font << /F1 3 0 R >> \
             /XObject << {xobjects} >> >> /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        )
    };
    let page = "/Outer Do\n1 g 10 80 500 60 re f\n";
    let inner = placed(&format!("{}{}", body(), target_at(100)));
    let pdf = pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 7 0 R \
         /Resources << /Font << /F1 3 0 R >> /XObject << /Outer 5 0 R >> >> >>"
            .to_string(),
        form("/Inner 6 0 R /Me 5 0 R", "/Inner Do\n"),
        form("", &inner),
        format!("<< /Length {} >>\nstream\n{page}\nendstream", page.len()),
    ]);
    let out = text_of(pdf);
    assert_count(&out, "number 7 of", 1);
    assert_count(&out, HIDDEN, 0);
}

/// At 2.3 pt type a line less than 1 pt under its clip lies wholly outside it. ~keep
#[test]
fn a_line_of_very_small_type_just_outside_its_clip_is_not_printed() {
    let outside = format!("q 20 102 300 20 re W n\nBT /F1 2.3 Tf 20 99.9 Td ({HIDDEN}) Tj ET\nQ\n");
    let out = page(&placed(&format!("{}{outside}", body())), "");
    assert_count(&out, HIDDEN, 0);
}

#[test]
fn each_form_is_searched_for_the_tag_once_per_document() {
    let forms = [
        ("Fa", "[0 0 10 10]", "0 0 5 5 re f"),
        ("Fb", "[0 0 10 10]", "0 0 5 5 re f"),
    ];
    let body = format!("{}/Fa Do\n/Fb Do\n", target_at(300));
    let pages = [("[0 0 600 800]", body.as_str()); 3];
    let doc = open(build_pages_pdf(&pages, &forms, "", ""));
    for page in 0..3 {
        doc.extract_text(page).unwrap();
    }
    let searches = doc.placed_tag_searches.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(searches, forms.len());
}

#[test]
fn a_later_page_reads_the_paint_for_a_tag_that_an_earlier_page_found_in_a_form() {
    let form = placed(&target_at(100));
    let forms = [("Fm0", "[0 0 600 800]", form.as_str())];
    let stream = "/Fm0 Do\n1 g 0 80 600 40 re f\n";
    let pages = [("[0 0 600 800]", stream); 2];
    let doc = open(build_pages_pdf(&pages, &forms, "", ""));
    for page in 0..2 {
        let text = doc.extract_text(page).unwrap();
        assert!(!text.contains(HIDDEN), "page {page}: {text:?}");
    }
}

/// An interrupt that the paint pass sees shows no more placed text. It fires at one question only, so
/// that no later check fails the read; one of the questions is the one of the paint pass.
#[test]
fn an_interrupted_paint_pass_shows_no_placed_text() {
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &placed(&target_at(100)))], &[], "", "");
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let read = |stop_at: usize| {
        let calls = std::sync::Arc::clone(&calls);
        calls.store(0, Ordering::Relaxed);
        let limits =
            ResourceLimits::default().with_interrupt(move || calls.fetch_add(1, Ordering::Relaxed) + 1 == stop_at);
        let doc = PdfDocument::from_bytes_with_limits(pdf.clone(), limits).expect("parse pdf");
        doc.placed_text_by_visibility.store(true, Ordering::Relaxed);
        doc.extract_text(0)
    };
    assert_count(&read(usize::MAX).unwrap(), HIDDEN, 1);
    let questions = calls.load(Ordering::Relaxed);
    assert!(
        (1..=questions).any(|stop_at| read(stop_at).is_ok_and(|text| !text.contains(HIDDEN))),
        "no question of {questions} stops the paint pass alone"
    );
}

/// A `Q` too many in a form does not end the clip of the page, and a `q` left open in it does not
/// keep its clip.
#[test]
fn the_q_and_clip_of_a_form_stay_in_the_form() {
    let extra = format!(
        "{}q 400 400 10 10 re W n\n/Fm Do\n{}Q\n",
        body(),
        placed(&target_at(100))
    );
    let open_clip = format!("{}/Fm Do\n{}", body(), placed(&target_at(100)));
    let after_page_q = format!(
        "{}q 400 400 10 10 re W n\n/Fm Do\nQ\n{}",
        body(),
        placed(&target_at(100))
    );
    // The second `Q` of a form must not reach the `q` of the page, and no frame of a form stays for a later `Q`. ~keep
    for (stream, form, count) in [
        (&extra, "Q\n", 0),
        (&extra, "Q\nQ\n", 0),
        (&open_clip, "q 400 400 10 10 re W n q\n", 1),
        (&after_page_q, "q\n", 1),
    ] {
        let forms = [("Fm", "[0 0 600 800]", form)];
        let pdf = build_pages_pdf(&[("[0 0 600 800]", stream)], &forms, "", "");
        assert_count(&text_of(pdf), HIDDEN, count);
    }
}

/// The added lines cost a second read only for a page that holds the tag, itself or in a form. ~keep
#[test]
fn only_a_page_with_the_tag_is_read_again() {
    let label = placed(&target_at(100));
    let (plain, tagged) = (body(), label.clone());
    let pages = [("[0 0 600 800]", plain.as_str()), ("[0 0 600 800]", tagged.as_str())];
    let doc = PdfDocument::from_bytes(build_pages_pdf(&pages, &[], "", "")).expect("parse pdf");
    let before = page_span_interpretations();
    assert!(doc.shown_placed_spans(0).unwrap().is_empty());
    assert_eq!(
        page_span_interpretations(),
        before,
        "a page without the tag is not read"
    );
    doc.shown_placed_spans(1).unwrap();
    assert!(page_span_interpretations() > before, "a tagged page is read");

    let forms = [("Fm", "[0 0 600 800]", label.as_str())];
    let doc = PdfDocument::from_bytes(build_forms_pdf("/Fm Do\n", &forms)).expect("parse pdf");
    let before = page_span_interpretations();
    doc.shown_placed_spans(0).unwrap();
    assert!(page_span_interpretations() > before, "a tag in a form is found");
}

/// One page with a font that writes down the page, twelve letters from y 720.
fn vertical_page(content: &str) -> Vec<u8> {
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n1 begincodespacerange\n<0000> <FFFF>\n\
                endcodespacerange\n1 beginbfrange\n<0041> <0054> <03B1>\nendbfrange\nendcmap end end";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources \
         << /Font << /F1 6 0 R >> /Properties << /MC0 << >> >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()),
        "<< /Type /Font /Subtype /Type0 /BaseFont /Vert /Encoding /Identity-V /DescendantFonts [7 0 R] \
         /ToUnicode 5 0 R >>"
            .to_string(),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Vert /DW 600 /CIDSystemInfo << /Registry (Adobe) \
         /Ordering (Identity) /Supplement 0 >> >>"
            .to_string(),
    ];
    let mut pdf = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for (number, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{body}\nendobj\n", number + 1));
    }
    let start = pdf.len();
    pdf.push_str("xref\n0 8\n0000000000 65535 f \n");
    for offset in offsets {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size 8 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
    ));
    pdf.into_bytes()
}

/// The box of a vertical glyph is not judged, so no vertical line is added: shown, clipped or covered. ~keep
#[test]
fn vertical_placed_text_is_not_added() {
    let codes: String = (0..12).map(|i| format!("{:04X}", 0x41 + i)).collect();
    let column = placed(&format!("BT /F1 20 Tf 300 720 Td <{codes}> Tj ET\n"));
    let covered = format!("{column}1 g 270 440 60 320 re f\n");
    for content in [column.clone(), covered, format!("q 270 600 60 160 re W n\n{column}Q\n")] {
        let doc = PdfDocument::from_bytes(vertical_page(&content)).expect("parse pdf");
        let lines = doc.shown_placed_spans(0).unwrap();
        assert!(lines.is_empty(), "{lines:?}");
    }
}

/// A white bar over the given part of the page, painted in the default gray space.
fn bar(x: i32, y: i32, width: i32, height: i32) -> String {
    format!("1 g {x} {y} {width} {height} re f 0 g\n")
}

/// A fill paints only inside the clip in force. ~keep
#[test]
fn a_bar_that_the_clip_cuts_away_hides_nothing() {
    let cut = format!("{}q 0 200 600 600 re W n\n{}Q\n", target_at(100), bar(0, 80, 600, 40));
    assert_count(&page(&placed(&cut), ""), HIDDEN, 1);
}

#[test]
fn a_later_cover_keeps_the_clip_shape_at_its_draw() {
    for (hole, count) in [("0 270 500 80 re", 1), ("400 270 100 80 re", 0)] {
        let content = format!(
            "{}q 0 0 600 800 re {hole} W* n 1 g 0 270 600 80 re f Q\n",
            target_at(300)
        );
        assert_eq!(page(&placed(&content), "").matches(HIDDEN).count(), count, "{hole}");
    }

    // Both clips apply at the cover, and Q must not change its recorded shape.
    let content = format!(
        "{}q 0 0 600 800 re 0 270 500 80 re W* n q 0 270 600 80 re W n \
         1 g 0 270 600 80 re f Q Q\n",
        target_at(300)
    );
    assert_count(&page(&placed(&content), ""), HIDDEN, 1);
}

#[test]
fn paints_in_hidden_marked_content_do_not_cover_placed_text() {
    let resources = "/Properties << /Layer 5 0 R >>";
    let content = format!("{} /OC /Layer BDC 1 g 0 270 600 80 re f /Fm Do EMC\n", target_at(300));
    let stream = placed(&content);
    for (state, count) in [("/OFF", 1), ("/ON", 0)] {
        let catalog = format!("/OCProperties << /OCGs [5 0 R] /D << {state} [5 0 R] >> >>");
        let lines = added(build_pages_pdf(
            &[("[0 0 600 800]", &stream)],
            &[("Fm", "[0 0 600 800]", "1 g 0 270 600 80 re f\n")],
            &catalog,
            resources,
        ));
        assert_count(&lines, HIDDEN, count);
    }
}

/// A second clip inside a first one leaves the part that both hold. ~keep
#[test]
fn placed_text_outside_the_first_of_two_clips_is_not_printed() {
    let clips = format!(
        "q 0 0 600 150 re W n q 0 50 600 750 re W n\n{}{}Q Q\n",
        text_lines_stream(&["Line that both clips hold".to_string()], 20, 120),
        target_at(300)
    );
    let out = page(&placed(&clips), "");
    assert_count(&out, HIDDEN, 0);
    assert_count(&out, "Line that both clips hold", 1);
}

/// Some producers clip or fill inside a text object. The text before the operator was painted
/// under the old clip, and a later bar lies over it. ~keep
#[test]
fn a_clip_or_a_bar_inside_a_text_object_applies_in_paint_order() {
    let open = format!("BT /F1 10 Tf 1 0 0 1 20 100 Tm [({HIDDEN})] TJ\n");
    let clipped = format!("q {open}0 200 600 600 re W n ET Q\n");
    assert_count(&page(&placed(&clipped), ""), HIDDEN, 1);
    let covered = format!("{open}{}ET\n", bar(0, 80, 600, 40));
    assert_count(&page(&placed(&covered), ""), HIDDEN, 0);
}

/// The four glyphs of the word have their centres at 24, 32, 41 and 49 across, and their left edges at
/// 20, 28, 37 and 45. A word shows when more than half of its glyphs show. ~keep
fn four_glyphs() -> String {
    text_lines_stream(&["MMMM".to_string()], 20, 100)
}

#[test]
fn a_word_with_a_bar_over_half_of_its_glyphs_is_not_printed() {
    for (from, count) in [(37, 0), (45, 1)] {
        let covered = format!("{}{}", four_glyphs(), bar(from, 80, 60, 40));
        assert_count(&page(&placed(&covered), ""), "MM", count * 2);
    }
}

/// A glyph is inside a clip when its centre is, wherever its left edge stands. ~keep
#[test]
fn a_clip_takes_a_glyph_by_its_centre() {
    for (width, count) in [(38, 0), (42, 1)] {
        let clipped = format!("q 0 0 {width} 600 re W n\n{}Q\n", four_glyphs());
        assert_count(&page(&placed(&clipped), ""), "MMMM", count);
    }
}

/// An added word that was cut from a longer run has the box of the word. ~keep
#[test]
fn an_added_word_cut_from_a_run_has_its_own_box() {
    let own = text_lines_stream(&["Sand".to_string()], 20, 300);
    let both = text_lines_stream(&["Sand Quartz".to_string()], 20, 300);
    let stream = format!("{}{own}{}", body(), placed(&both));
    let span = only_span(build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", ""));
    assert_eq!(span.text, "Quartz");
    // "Sand " is 26.13 wide in Helvetica at 10 points. ~keep
    assert!((span.bbox.x - 46.13).abs() < 0.1, "{:?}", span.bbox);
}

/// The page's own text is what the first read gives, so the second read gives none of it.
#[test]
fn the_second_read_gives_no_text_of_the_page_itself() {
    let own = format!("{}{}", target_at(100), placed(&body()));
    let out = page(&own, "");
    assert_count(&out, HIDDEN, 0);
    assert_count(&out, "number 7 of", 1);
}

/// A filled box hides the text whatever its colour space is and however its outline is drawn.
#[test]
fn placed_text_under_a_calibrated_fill_or_a_box_of_lines_is_not_printed() {
    let lines = "1 g 0 80 m 600 80 l 600 120 l 0 120 l h f\n";
    let calibrated = "/Cal cs 1 1 1 sc 0 80 600 40 re f\n";
    let resources = "/ColorSpace << /Cal [/CalRGB << /WhitePoint [0.95 1 1.09] >>] >>";
    for cover in [lines, calibrated] {
        let covered = format!("{}{cover}", target_at(100));
        assert_count(&page(&placed(&covered), resources), HIDDEN, 0);
    }
}

/// The lines that a one-page document adds.
fn added(pdf: Vec<u8>) -> String {
    let doc = PdfDocument::from_bytes(pdf).expect("parse pdf");
    let spans = doc.shown_placed_spans(0).unwrap();
    spans.into_iter().map(|span| span.text + "\n").collect()
}

/// The one added span of a page.
#[track_caller]
fn only_span(pdf: Vec<u8>) -> crate::layout::TextSpan {
    let doc = PdfDocument::from_bytes(pdf).expect("parse pdf");
    let mut spans = doc.shown_placed_spans(0).unwrap();
    assert_eq!(spans.len(), 1, "{spans:?}");
    spans.remove(0)
}

/// A list mark, its word space as a tagged show, and a move from the start of the line. The text
/// after it is one span with the mark, and the widths of that span do not count the move. ~keep
fn marked_line(text: &str, y: i32) -> String {
    format!(
        "BT /F1 1 Tf 7 0 0 7 10 {y} Tm (*) Tj /Span << /ActualText <FEFF2002> >> BDC ( ) Tj EMC \
         0.816 0 Td ({text}) Tj ET\n"
    )
}

/// A footnote and a heading of the page itself, on a page with a placed region. ~keep
#[test]
fn a_line_of_the_page_itself_is_not_added_again() {
    for (line, y) in [
        ("The associated rate includes a margin below the rate", 100),
        ("Desordres complexes", 500),
    ] {
        let stream = format!("{}{}{}", body(), marked_line(line, y), placed(&target_at(300)));
        let lines = added(build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", ""));
        assert_eq!(lines, format!("{HIDDEN}\n"));
    }
}

/// A region that redraws a line of the page is dropped as a whole by the first read. Its copy of the
/// line stands where the line is, so only the other part of the region is added. ~keep
#[test]
fn a_placed_copy_of_a_marked_line_is_not_added_again() {
    let line = marked_line("The associated rate includes a margin below the rate", 100);
    let region = placed(&format!("{line}{}", target_at(300)));
    let stream = format!("{}{line}{region}", body());
    let lines = added(build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", ""));
    assert_eq!(lines, format!("{HIDDEN}\n"));
}

#[test]
fn white_placed_text_on_white_paper_is_not_added() {
    let white = format!("1 g\n{}0 g\n", target_at(300));
    let stream = format!("{}{}", body(), placed(&white));
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
    assert_count(&added(pdf.clone()), HIDDEN, 0);

    let doc = PdfDocument::from_bytes(pdf).expect("parse pdf");
    doc.set_keep_white_text(true);
    let lines = doc.shown_placed_spans(0).unwrap();
    assert_eq!(
        lines.iter().filter(|span| span.text.contains(HIDDEN)).count(),
        1,
        "{lines:?}"
    );
}

#[test]
fn a_white_placed_label_on_a_dark_box_is_added() {
    let label = format!("0 g 10 290 400 24 re f\n1 g\n{}0 g\n", target_at(300));
    let stream = format!("{}{}", body(), placed(&label));
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
    assert_count(&added(pdf), HIDDEN, 1);
}

/// The words of a line that run past the edge of the visible page do not show. ~keep
#[test]
fn placed_words_outside_the_visible_box_are_not_added() {
    let line = "Alpha bravo charlie delta echo foxtrot golf hotel india juliett Zulu".to_string();
    let stream = placed(&text_lines_stream(&[line], 260, 300));
    for boxes in ["[0 0 500 800]", "[0 0 900 800] /CropBox [0 0 500 800]"] {
        let out = added(build_pages_pdf(&[(boxes, &stream)], &[], "", ""));
        assert_count(&out, "Alpha", 1);
        assert_count(&out, "Zulu", 0);
    }
}

/// A form paints nothing outside its /BBox, so a fill that lies there hides nothing. ~keep
#[test]
fn a_fill_outside_the_box_of_its_form_hides_nothing() {
    let stream = format!("{}{}/Fm0 Do\n", body(), placed(&target_at(300)));
    let cover = "1 g 0 290 500 24 re f\n";
    let cut = build_forms_pdf(&stream, &[("Fm0", "[0 0 600 100]", cover)]);
    assert_count(&added(cut), HIDDEN, 1);
    let whole = build_forms_pdf(&stream, &[("Fm0", "[0 0 600 800]", cover)]);
    assert_count(&added(whole), HIDDEN, 0);
}

/// A form whose resources name no font and no XObject can still paint over placed text. ~keep
#[test]
fn a_fill_in_a_form_with_empty_resources_hides_the_text() {
    let stream = format!("{}{}/Fm0 Do\n", body(), placed(&target_at(300)));
    let cover = "1 g 0 290 500 24 re f\n";
    let pdf = pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 5 0 R \
         /Resources << /Font << /F1 3 0 R >> /XObject << /Fm0 6 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 600 800] /Resources << >> /Length {} >>\nstream\n{cover}\nendstream",
            cover.len()
        ),
    ]);
    let out = added(pdf);
    assert_count(&out, HIDDEN, 0);
}

/// A `TJ` offset after the last glyph moves the pen back and is no part of the glyph. ~keep
#[test]
fn a_fill_over_the_last_glyph_before_a_wide_offset_hides_it() {
    let line = format!("BT /F2 10 Tf 20 300 Td [({HIDDEN} Z) 10000] TJ ET\n");
    let stream = format!("{}{}1 g 158 290 18 24 re f\n", body(), placed(&line));
    let out = added(build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", ""));
    assert_count(&out, HIDDEN, 1);
    assert_count(&out, "Z", 0);
}

/// A run that a second `Tm` stretches is judged at the place the page draws it. ~keep
#[test]
fn a_fill_over_the_end_of_a_stretched_run_hides_that_part() {
    let line = "BT /F2 10 Tf 1 0 0 1 20 300 Tm (Quartz ) Tj 2 0 0 1 62 300 Tm (target) Tj ET\n";
    let stream = format!("{}{}1 g 62 290 100 24 re f\n", body(), placed(line));
    let out = added(build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", ""));
    assert_count(&out, "Quartz", 1);
    assert_count(&out, "target", 0);
}

/// The box of a run under a scaled matrix is where the page draws it, so a fill far to its right
/// hides nothing. ~keep
#[test]
fn a_fill_beside_a_scaled_line_hides_nothing() {
    let line = format!("BT /F1 1 Tf 10 0 0 10 20 300 Tm ({HIDDEN}) Tj ET\n");
    assert_eq!(
        added_after("", &format!("{line}1 g 300 290 300 24 re f\n")),
        format!("{HIDDEN}\n")
    );
}

/// A form that the resources name and no content draws is not decoded. ~keep
#[test]
fn a_form_that_nothing_draws_is_not_searched_for_the_tag() {
    let stream = format!("{}/Fm0 Do\n", body());
    let note = text_lines_stream(&["note".to_string()], 20, 100);
    let pdf = build_forms_pdf(
        &stream,
        &[("Fm0", "[0 0 600 800]", &note), ("Fm1", "[0 0 600 800]", &note)],
    );
    let doc = PdfDocument::from_bytes(pdf).expect("parse pdf");
    assert!(doc.shown_placed_spans(0).unwrap().is_empty());
    assert_eq!(doc.placed_tag_searches.load(Ordering::Relaxed), 1);
}

/// The first read drops the small region of the page and keeps the long region of the form. The line
/// that it keeps is not added again, on an upright page and on a turned one. ~keep
#[test]
fn a_kept_marked_placed_line_is_not_added_again() {
    let line = "The associated rate includes a margin below the rate";
    let annex: Vec<String> = (0..30)
        .map(|i| format!("Annex entry {i} lists further matter"))
        .collect();
    let kept = placed(&format!(
        "{}{}",
        text_lines_stream(&annex, 320, 780),
        marked_line(line, 100)
    ));
    let stream = format!("{}{}/Fm Do\n", body(), placed(&target_at(300)));
    for media_box in ["[0 0 600 800]", "[0 0 600 800] /Rotate 180"] {
        let pdf = build_pages_pdf(
            &[(media_box, &stream)],
            &[("Fm", "[0 0 600 800]", kept.as_str())],
            "",
            "",
        );
        let first = PdfDocument::from_bytes(pdf.clone())
            .expect("parse pdf")
            .extract_text(0)
            .unwrap();
        assert_count(&first, "Annex entry 7 lists", 1);
        assert_count(&first, HIDDEN, 0);
        assert_eq!(added(pdf), format!("{HIDDEN}\n"), "{media_box}");
    }
}

/// A viewer does not show a form whose layer is off. Object 5 is that layer. ~keep
#[test]
fn placed_text_of_a_form_with_a_layer_that_is_off_is_not_added() {
    let stream = format!("{}{}", body(), placed(&format!("{}/Fm Do\n", target_at(300))));
    let note = "BT /F1 10 Tf 20 200 Td (Stray marks of another page) Tj ET\n";
    for (state, count) in [("/OFF", 0), ("/ON", 1)] {
        let catalog = format!("/OCProperties << /OCGs [5 0 R] /D << {state} [5 0 R] >> >>");
        let lines = added(build_pages_pdf(
            &[("[0 0 600 800]", &stream)],
            &[("Fm", "[0 0 600 800] /OC 5 0 R", note)],
            &catalog,
            "",
        ));
        assert_count(&lines, HIDDEN, 1);
        assert_count(&lines, "Stray", count);
    }
}

/// The clip is not one upright box. In each case the end of the line lies outside the clip path and
/// inside the box around it, so the box around a clip path does not decide. ~keep
#[test]
fn placed_text_under_a_clip_that_is_not_one_box_is_not_added() {
    for (clip, y) in [
        // Two windows, the line between them. ~keep
        ("0 250 600 20 re 0 330 600 20 re W n\n", 300),
        // A triangle. ~keep
        ("0 200 m 600 200 l 600 800 l h W n\n", 300),
        // A frame under the even-odd rule, the line in its hole. ~keep
        ("0 0 600 800 re 10 200 500 200 re W* n\n", 300),
        // A round clip. ~keep
        ("0 200 m 0 600 600 600 600 200 c h W n\n", 450),
        // A box under a turned matrix, then the matrix is turned back. ~keep
        (
            "0.7071 0.7071 -0.7071 0.7071 300 0 cm 0 0 300 300 re W n 0.7071 -0.7071 0.7071 0.7071 -212.13 212.13 cm\n",
            300,
        ),
    ] {
        let stream = format!("{}{}", body(), placed(&format!("q {clip}{}Q\n", target_at(y))));
        let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
        assert_count(&added(pdf), "tence", 0);
    }
}

/// The line lies inside each of these clip paths: at 300, with its centres at 303.
#[test]
fn placed_text_inside_a_clip_that_is_not_one_box_is_added() {
    for clip in [
        // A box with round corners. ~keep
        "10 270 m 10 260 20 250 30 250 c 570 250 l 590 250 590 260 590 270 c 590 330 l 590 340 580 350 570 350 c \
         30 350 l 10 350 10 340 10 330 c h W n\n",
        // A curve that only its chords make wide enough. ~keep
        "0 200 m 0 600 600 600 600 200 c h W n\n",
        "-100 150 m -100 600 900 500 v h W n\n",
        // A triangle. ~keep
        "0 250 m 600 250 l 0 600 l h W n\n",
        // The line in the second of two windows that lines draw. ~keep
        "0 500 m 600 500 l 600 540 l h 0 250 m 600 250 l 0 450 l h W n\n",
        // The line in the ring of a frame, under the even-odd rule. ~keep
        "0 0 600 800 re 10 500 500 200 re W* n\n",
        // Under the nonzero rule, two boxes drawn the same way round have no hole. ~keep
        "0 0 600 800 re 10 200 500 200 re W n\n",
        // A second triangle from the point that closed the first. ~keep
        "0 250 m 10 250 l 0 260 l h 600 250 l 0 600 l h W n\n",
    ] {
        let stream = format!("{}{}", body(), placed(&format!("q {clip}{}Q\n", target_at(300))));
        let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
        assert_eq!(added(pdf).matches(HIDDEN).count(), 1, "{clip}");
    }
}

/// Each clip path in force must hold the glyph, and `Q` ends the ones after `q`.
#[test]
fn placed_text_must_be_inside_every_clip_path() {
    let outer = "0 500 m 600 500 l 0 800 l h W n\n";
    let inner = "0 250 m 600 250 l 0 600 l h W n\n";
    let both = format!("q {outer}{inner}{}Q\n", target_at(300));
    let after = format!("q {inner}q {outer}Q\n{}Q\n", target_at(300));
    for (content, count) in [(both, 0), (after, 1)] {
        let stream = format!("{}{}", body(), placed(&content));
        let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
        assert_eq!(added(pdf).matches(HIDDEN).count(), count, "{content}");
    }
}

/// A clip path with very many points is not walked for each glyph: no text under it is added.
#[test]
fn placed_text_under_a_clip_path_of_very_many_points_is_not_added() {
    let teeth: String = (0..5000)
        .map(|i| format!("{} {} l ", 600 - i % 600, 600 + i % 2))
        .collect();
    let clip = format!("0 200 m 600 200 l {teeth}0 600 l h W n\n");
    let stream = format!("{}{}", body(), placed(&format!("q {clip}{}Q\n", target_at(300))));
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
    assert_count(&added(pdf), HIDDEN, 0);
}

/// A clip of one box that four lines draw shows the text inside it. ~keep
#[test]
fn placed_text_under_a_box_that_four_lines_draw_is_added() {
    let clip = "0 200 m 600 200 l 600 600 l 0 600 l h W n\n";
    let stream = format!("{}{}", body(), placed(&format!("q {clip}{}Q\n", target_at(300))));
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
    assert_count(&added(pdf), HIDDEN, 1);
}

#[test]
fn placed_text_of_size_0_is_not_added() {
    let line = format!("BT /F1 0 Tf 20 300 Td ({HIDDEN}) Tj ET\n");
    let stream = format!("{}{}", body(), placed(&line));
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
    assert_count(&added(pdf), "Quartz", 0);
}

/// A placed copy of a line of the page, beside it or just above it, is added as often as the page's own
/// read prints the same two drawings, less the one that the page text holds. ~keep
#[test]
fn a_second_drawing_is_removed_as_the_page_read_removes_it() {
    for (x, y) in [(32.0, 300.0), (20.0, 301.4)] {
        let copy = format!("BT /F1 10 Tf {x} {y} Td ({HIDDEN}) Tj ET\n");
        let pdf = |second: &str| {
            let stream = format!("{}{}{second}", body(), target_at(300));
            build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "")
        };
        let both = PdfDocument::from_bytes(pdf(&copy))
            .expect("parse pdf")
            .extract_text(0)
            .unwrap();
        let out = added(pdf(&placed(&copy)));
        assert_eq!(
            out.matches(HIDDEN).count(),
            both.matches(HIDDEN).count() - 1,
            "{x} {y}: {both:?}"
        );
    }
}

/// Lines that are enough text for the first read to keep their region.
fn many_lines(word: &str, count: usize, y: i32) -> String {
    let lines: Vec<String> = (0..count)
        .map(|i| format!("{word} item{word} {} alpha{word} beta{word} gamma{word}", i % 10))
        .collect();
    text_lines_stream(&lines, 20, y)
}

/// What the first read prints is not read again, so one show cannot come out twice.
#[test]
fn a_region_that_the_first_read_prints_is_not_read_again() {
    let region = placed(&many_lines("Quartz", 30, 780));
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &region)], &[], "", "");
    let first = PdfDocument::from_bytes(pdf.clone()).expect("parse pdf");
    assert_count(&first.extract_text(0).unwrap(), "Quartz itemQuartz 7 ", 3);
    assert_eq!(text_of(pdf), "");
}

/// A region that the first read rejects by its size is not on either side of the duplicate test of a
/// later region, so the two reads judge that region alike.
#[test]
fn a_rejected_region_does_not_change_the_verdict_of_a_later_form() {
    let form = placed(&many_lines("Quartz", 30, 780));
    let stream = format!(
        "{}{}/Fm0 Do\n",
        many_lines("Basalt", 12, 300),
        placed(&many_lines("Quartz", 10, 140))
    );
    let pdf = build_pages_pdf(
        &[("[0 0 600 800]", &stream)],
        &[("Fm0", "[0 0 600 800]", &form)],
        "",
        "",
    );
    let first = PdfDocument::from_bytes(pdf.clone()).expect("parse pdf");
    assert_count(&first.extract_text(0).unwrap(), "Quartz itemQuartz 7 ", 3);
    assert_count(&text_of(pdf), "Quartz itemQuartz 7 ", 1);
}

/// The added lines of one page whose placed region holds `region`, after page text `page`.
fn added_after(page: &str, region: &str) -> String {
    let stream = format!("{page}{}", placed(region));
    added(build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", ""))
}

#[test]
fn a_word_of_which_a_quarter_stands_on_the_page_is_added() {
    let page = text_lines_stream(&["a".to_string()], 20, 300);
    let region = text_lines_stream(&["abcd".to_string()], 20, 300);
    assert_eq!(added_after(&page, &region), "abcd\n");
}

/// The box of the shown part of a line ends where that part ends, not where the line ends. ~keep
#[test]
fn the_box_of_a_shown_part_ends_with_the_part() {
    let line = format!("BT /F1 10 Tf 1 0 0 1 20 100 Tm ({SPLIT}) Tj ET\n");
    let stream = placed(&format!("{line}1 g 66 80 500 40 re f\n"));
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
    let bbox = only_span(pdf).bbox;
    assert!(bbox.x + bbox.width < 80.0, "{bbox:?}");
}

/// A code that stands for two characters leaves the run with fewer widths than characters. The box of
/// the shown part still ends where that part ends. ~keep
#[test]
fn the_box_of_a_shown_part_with_a_ligature_ends_with_the_part() {
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n1 begincodespacerange\n<0000> <FFFF>\n\
                endcodespacerange\n2 beginbfchar\n<0001> <00660069>\n<0002> <0020>\nendbfchar\n1 beginbfrange\n<0041> <005A> <0041>\n\
                endbfrange\nendcmap end end";
    let content =
        placed("BT /F1 10 Tf 20 100 Td <00010041004200430044000200450046004700480049>Tj ET\n1 g 56 80 500 40 re f\n");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources \
         << /Font << /F1 6 0 R >> /Properties << /MC0 << >> >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()),
        "<< /Type /Font /Subtype /Type0 /BaseFont /Lig /Encoding /Identity-H /DescendantFonts [7 0 R] \
         /ToUnicode 5 0 R >>"
            .to_string(),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Lig /DW 600 /CIDSystemInfo << /Registry (Adobe) \
         /Ordering (Identity) /Supplement 0 >> >>"
            .to_string(),
    ];
    let mut pdf = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for (number, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{body}\nendobj\n", number + 1));
    }
    let start = pdf.len();
    pdf.push_str("xref\n0 8\n0000000000 65535 f \n");
    for offset in offsets {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size 8 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
    ));
    let span = only_span(pdf.into_bytes());
    assert_eq!(span.text.trim_end(), "fiABCD");
    assert!(span.bbox.x + span.bbox.width < 66.0, "{span:?}");
}

/// A replacement text with more characters than glyphs leaves the run without a width for each
/// character. The box of the shown part still ends where that part ends. ~keep
#[test]
fn the_box_of_a_shown_part_of_replacement_text_ends_with_the_part() {
    let line = "BT /F1 10 Tf 20 100 Td /Span << /ActualText (OOOOOOOOOO OOOOOOOOOO) >> BDC (OOOOOOOOOO) Tj EMC ET\n";
    let stream = placed(&format!("{line}1 g 58 80 500 40 re f\n"));
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
    let span = only_span(pdf);
    assert_eq!(span.text.trim_end(), "OOOOOOOOOO");
    assert!(span.bbox.x + span.bbox.width < 64.0, "{span:?}");
}

/// The shown part of a covered line keeps its place on a turned baseline.
#[test]
fn a_shown_part_of_a_covered_line_keeps_its_place() {
    let line = format!("BT /F1 10 Tf 0.866 0.5 -0.5 0.866 20 100 Tm ({SPLIT}) Tj ET\n");
    let stream = placed(&format!("{line}1 g 0 80 66 80 re f\n"));
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
    let span = only_span(pdf);
    assert_eq!(span.text, "ZZZZZZZ");
    let bbox = span.bbox;
    assert!((bbox.x - 69.6).abs() < 2.0 && (bbox.y - 128.6).abs() < 2.0, "{bbox:?}");
}

#[test]
fn a_white_cmyk_box_hides_the_text() {
    let covered = format!("{}0 0 0 0 k 0 80 600 40 re f\n", target_at(100));
    assert_count(&page(&placed(&covered), ""), HIDDEN, 0);
}

/// The second reader reads with the key that the caller's password gave the first.
#[test]
fn placed_text_of_an_opened_encrypted_document_is_added() {
    let content = placed("BT /F1 12 Tf 10 30 Td (placed behind a password) Tj ET\n");
    let pdf = super::open::rc4_encrypted_page(content.as_bytes());
    let doc = PdfDocument::from_bytes(pdf).expect("parse pdf");
    assert!(doc.authenticate(b"secret").expect("authenticate"));
    let spans = doc.shown_placed_spans(0).unwrap();
    assert_eq!(
        spans.first().map(|span| span.text.as_str()),
        Some("placed behind a password")
    );
}

/// The second reader reads under the size limits of the caller, not under the default ones.
#[test]
fn the_second_reader_takes_the_size_limits() {
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &placed(&target_at(100)))], &[], "", "");
    let limits = ResourceLimits {
        max_operators: 123_456,
        ..ResourceLimits::default()
    };
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).expect("parse pdf");
    doc.shown_placed_spans(0).unwrap();
    let reader = doc
        .shown_reader_state
        .lock_or_recover()
        .reader
        .clone()
        .expect("second reader");
    assert_eq!(reader.limits().max_operators, 123_456);
}

/// The second reader stops with the first: it takes the limits, and so the interrupt.
#[test]
fn the_second_reader_takes_the_interrupt() {
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &placed(&target_at(100)))], &[], "", "");
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = std::sync::Arc::clone(&flag);
    let limits = ResourceLimits::default().with_interrupt(move || seen.load(Ordering::Relaxed));
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).expect("parse pdf");
    doc.shown_placed_spans(0).unwrap();
    flag.store(true, Ordering::Relaxed);
    let reader = doc
        .shown_reader_state
        .lock_or_recover()
        .reader
        .clone()
        .expect("second reader");
    assert!(reader.limits().check_interrupt().is_err());
}

/// A form whose layer is off paints nothing, so a fill in it hides no text. Object 5 is that layer. ~keep
#[test]
fn a_fill_in_a_form_with_a_layer_that_is_off_hides_nothing() {
    let stream = format!("{}{}/Fm Do\n", body(), placed(&target_at(300)));
    for (state, count) in [("/OFF", 1), ("/ON", 0)] {
        let catalog = format!("/OCProperties << /OCGs [5 0 R] /D << {state} [5 0 R] >> >>");
        let lines = added(build_pages_pdf(
            &[("[0 0 600 800]", &stream)],
            &[("Fm", "[0 0 600 800] /OC 5 0 R", "1 g 0 290 500 24 re f\n")],
            &catalog,
            "",
        ));
        assert_count(&lines, HIDDEN, count);
    }
}

/// A form inside a form whose layer is off is not shown, although it names no layer of its own. ~keep
#[test]
fn text_of_a_form_inside_a_form_with_a_layer_that_is_off_is_not_added() {
    let stream = format!("{}{}", body(), placed(&format!("{}/Out Do\n", target_at(300))));
    let note = "BT /F1 10 Tf 20 200 Td (Stray marks of another page) Tj ET\n";
    let form = |resources: &str, layer: &str, content: &str| {
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 600 800] {layer} /Resources << {resources} >> \
             /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        )
    };
    for (state, count) in [("/OFF", 0), ("/ON", 1)] {
        let pdf = pdf_from_objects(&[
            format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] /D << {state} [5 0 R] >> >> >>"),
            "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 6 0 R \
             /Resources << /Font << /F1 3 0 R >> /XObject << /Out 7 0 R >> >> >>"
                .to_string(),
            "<< /Type /OCG /Name (Layer) >>".to_string(),
            format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
            form("/XObject << /In 8 0 R >>", "/OC 5 0 R", "/In Do\n"),
            form("/Font << /F1 3 0 R >>", "", &format!("{note}1 g 0 290 500 24 re f\n")),
        ]);
        let lines = added(pdf);
        // The inner form also fills over the placed line. ~keep
        assert_count(&lines, HIDDEN, 1 - count);
        assert_count(&lines, "Stray", count);
    }
}

/// A clip path with more points than the reader keeps cannot be read, so the text inside it stays
/// out. The four corners come first and the many points run down the left side, so the part that the
/// reader keeps still holds the line. ~keep
#[test]
fn placed_text_inside_a_clip_with_too_many_points_is_not_added() {
    for (points, count) in [(8, 1), (5000, 0)] {
        let edge: String = (1..=points)
            .map(|i| format!("0 {:.3} l ", 400.0 - 320.0 * i as f32 / points as f32))
            .collect();
        let clip = format!("q 0 80 m 600 80 l 600 400 l 0 400 l {edge}h W n\n{}Q\n", target_at(300));
        let stream = format!("{}{}", body(), placed(&clip));
        let lines = added(build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", ""));
        assert_count(&lines, HIDDEN, count);
    }
}

/// A fill of no width paints nothing, also where it runs through the middle of a glyph. The first word
/// of the Courier line is one letter with its centre at 23. ~keep
#[test]
fn a_fill_without_area_hides_nothing() {
    let line = format!("BT /F2 10 Tf 20 300 Td (Z {HIDDEN}) Tj ET\n");
    for (fill, count) in [("1 g 23 290 0 30 re f", 1), ("1 g 22 290 2 30 re f", 0)] {
        let stream = format!("{}{}{fill}\n", body(), placed(&line));
        let lines = added(build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", ""));
        assert_count(&lines, "Z", count);
        assert_count(&lines, HIDDEN, 1);
    }
}

/// Text shows when one of the paints of its render mode has an alpha above 0.
#[test]
fn placed_text_drawn_with_alpha_0_is_not_added() {
    let resources = "/ExtGState << /Fill << /ca 0 >> /Stroke << /CA 0 >> /Both << /ca 0 /CA 0 >> >>";
    for (state, mode, count) in [
        ("/Fill", 0, 0),
        ("/Stroke", 1, 0),
        ("/Both", 2, 0),
        ("/Fill", 1, 1),
        ("/Stroke", 0, 1),
        ("/Fill", 2, 1),
    ] {
        let stream = placed(&format!("{state} gs {mode} Tr\n{}", target_at(100)));
        let out = page(&stream, resources);
        assert_eq!(out.matches(HIDDEN).count(), count, "{state} {mode}: {out:?}");
    }
}

#[test]
fn buffered_placed_text_uses_the_alpha_at_its_draw() {
    let resources = "/ExtGState << /Off << /ca 0 >> /On << /ca 1 >> >>";
    for (before, after, count) in [("/Off", "/On", 0), ("/On", "/Off", 1)] {
        let content = format!("{before} gs BT /F2 12 Tf 20 300 Td ({HIDDEN}) Tj {after} gs ET\n");
        assert_eq!(
            page(&placed(&content), resources).matches(HIDDEN).count(),
            count,
            "{before} then {after}"
        );
    }
}

#[test]
fn buffered_placed_text_keeps_its_clip_when_q_restores() {
    let content = format!("q 0 200 600 400 re W n BT /F2 12 Tf 20 100 Td ({HIDDEN}) Tj Q ET\n");
    assert_count(&page(&placed(&content), ""), HIDDEN, 0);
    let content = format!("q 0 200 600 400 re W n BT /F2 12 Tf 20 300 Td ({HIDDEN}) Tj Q ET\n");
    assert_count(&page(&placed(&content), ""), HIDDEN, 1);
}

/// A hidden drawing of a label does not stand for the visible drawing at its place.
#[test]
fn a_visible_copy_of_hidden_placed_text_is_added() {
    let resources = "/ExtGState << /Both << /ca 0 /CA 0 >> >>";
    let line = target_at(300);
    for hide in ["/Both gs", "3 Tr"] {
        let hidden = format!("q {hide}\n{line}Q\n");
        let counts = [format!("{hidden}{line}"), format!("{line}{hidden}"), hidden.clone()].map(|content| {
            let pdf = build_pages_pdf(&[("[0 0 600 800]", &placed(&content))], &[], "", resources);
            added(pdf).matches(HIDDEN).count()
        });
        assert_eq!(counts, [1, 1, 0], "{hide}: hidden first, hidden second, hidden alone");
    }
}

/// A form box cuts by each glyph's own width, without the character spacing, also in placed text with a `TJ`
/// offset after its last glyph. ~keep
#[test]
fn a_form_box_cuts_spaced_placed_text_by_glyph() {
    let cut = |show: &str, edge: u32| {
        let form = placed(&format!("BT /F2 10 Tf 100 50 Td 3 Tc {show} ET\n"));
        let pdf = build_pages_pdf(
            &[("[0 0 600 800]", "q 1 0 0 1 0 400 cm /Fm0 Do Q")],
            &[("Fm0", &format!("[90 40 {edge} 65]"), &form)],
            "",
            "",
        );
        text_of(pdf).trim().to_string()
    };
    // No offset follows the last glyph, so nothing is trimmed.
    assert_eq!(cut("(01) Tj", 112), "01");
    assert_eq!(cut("(01) Tj", 107), "0");
    // The offset after the last glyph is trimmed off the box. It is below a word gap: a wider one splits
    // the run, and then nothing is left to trim.
    assert_eq!(cut("[(01) -150] TJ", 112), "01");
    assert_eq!(cut("[(01) -150] TJ", 107), "0");
}

/// Erasure applies to both reads, whether set before or after the second reader exists.
#[test]
fn placed_reader_obeys_current_erasure_regions() {
    let stream = format!("{}{}", body(), placed(&target_at(300)));
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
    let doc = PdfDocument::from_bytes(pdf).expect("parse pdf");
    let region = crate::geometry::Rect::new(0.0, 285.0, 600.0, 35.0);
    doc.erase_region(0, region).unwrap();
    assert!(doc.shown_placed_spans(0).unwrap().is_empty());
    doc.clear_erase_regions(0).unwrap();
    assert!(
        doc.shown_placed_spans(0)
            .unwrap()
            .iter()
            .any(|span| span.text.contains(HIDDEN))
    );
    doc.erase_region(0, region).unwrap();
    assert!(doc.shown_placed_spans(0).unwrap().is_empty());
    doc.clear_erase_regions(0).unwrap();
    assert!(
        doc.shown_placed_spans(0)
            .unwrap()
            .iter()
            .any(|span| span.text.contains(HIDDEN))
    );
}

/// Changing the white-text policy also changes an already initialized second reader.
#[test]
fn placed_reader_obeys_current_white_text_policy() {
    let white = format!("1 g\n{}0 g\n", target_at(300));
    let stream = format!("{}{}", body(), placed(&white));
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
    let doc = PdfDocument::from_bytes(pdf).expect("parse pdf");
    let contains_target = || {
        doc.shown_placed_spans(0)
            .unwrap()
            .iter()
            .any(|span| span.text.contains(HIDDEN))
    };
    assert!(!contains_target());
    doc.set_keep_white_text(true);
    assert!(contains_target());
    doc.set_keep_white_text(false);
    assert!(!contains_target());
}

/// A read before authentication must not cache an unusable second reader.
#[test]
fn placed_reader_is_created_only_after_authentication() {
    let content = placed("BT /F1 12 Tf 10 30 Td (placed behind a password) Tj ET\n");
    let doc = PdfDocument::from_bytes(super::open::rc4_encrypted_page(content.as_bytes())).expect("parse pdf");
    assert!(doc.shown_placed_spans(0).unwrap().is_empty());
    assert!(doc.shown_reader_state.lock_or_recover().reader.is_none());
    assert!(doc.authenticate(b"secret").expect("authenticate"));
    let spans = doc.shown_placed_spans(0).unwrap();
    assert_eq!(
        spans.first().map(|span| span.text.as_str()),
        Some("placed behind a password")
    );
}

/// An interrupt callback may change the snapshot while a read is in progress.
#[test]
fn placed_reader_discards_a_snapshot_invalidated_by_an_interrupt_callback() {
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, OnceLock, Weak};

    let document = Arc::new(OnceLock::<Weak<PdfDocument>>::new());
    let fired = Arc::new(AtomicBool::new(false));
    let callback_document = Arc::clone(&document);
    let callback_fired = Arc::clone(&fired);
    let limits = ResourceLimits::default().with_interrupt(move || {
        if let Some(doc) = callback_document.get().and_then(Weak::upgrade)
            && !callback_fired.swap(true, Ordering::SeqCst)
        {
            doc.invalidate_shown_reader();
        }
        false
    });
    let stream = format!("{}{}", body(), placed(&target_at(300)));
    let pdf = build_pages_pdf(&[("[0 0 600 800]", &stream)], &[], "", "");
    let doc = Arc::new(PdfDocument::from_bytes_with_limits(pdf, limits).expect("parse pdf"));
    assert!(document.set(Arc::downgrade(&doc)).is_ok());
    assert!(doc.shown_placed_spans(0).unwrap().is_empty());
    assert!(fired.load(Ordering::SeqCst));
    assert!(
        doc.shown_placed_spans(0)
            .unwrap()
            .iter()
            .any(|span| span.text.contains(HIDDEN))
    );
}

fn inherited_placed_form_pdf(relay_resources: &str) -> Vec<u8> {
    let form = |resources: &str, content: &str| {
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 600 800] {resources} /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        )
    };
    let page = format!("/Outer Do\n{}", body());
    let tagged = placed(&target_at(300));
    pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 9 0 R \
         /Resources << /Font << /F1 3 0 R >> /XObject << /Outer 5 0 R /Relay 6 0 R /Warm 7 0 R /Leaf 8 0 R >> >> >>"
            .to_string(),
        form(
            "/Resources << /Font << /F1 3 0 R >> /XObject << /Relay 6 0 R /Leaf 7 0 R >> >>",
            "/Relay Do\n",
        ),
        form(relay_resources, "q Q /Leaf Do\n"),
        form("", &tagged),
        form("", "q Q\n"),
        format!("<< /Length {} >>\nstream\n{page}\nendstream", page.len()),
    ])
}

fn discovers_placed_form(doc: &PdfDocument, content: &[u8]) -> crate::Result<bool> {
    let resources = doc.get_page_resources_shared(0)?;
    crate::extractors::TextExtractor::forms_hold_the_tag(doc, content, &resources)
}

#[test]
fn placed_form_discovery_uses_the_effective_inherited_resources() {
    let inherited = inherited_placed_form_pdf("");
    let overridden = inherited_placed_form_pdf("/Resources << >>");
    let doc = PdfDocument::from_bytes(inherited.clone()).unwrap();
    // The same relay first resolves /Leaf to the page's ordinary Form.
    // Its cached scan must resolve /Leaf anew when called through /Outer.
    assert!(!discovers_placed_form(&doc, b"/Relay Do").unwrap());
    assert!(discovers_placed_form(&doc, b"/Outer Do").unwrap());
    assert_count(&text_of(inherited), HIDDEN, 1);

    let doc = PdfDocument::from_bytes(overridden.clone()).unwrap();
    assert!(!discovers_placed_form(&doc, b"/Outer Do").unwrap());
    assert_count(&text_of(overridden), HIDDEN, 0);
}

#[test]
fn placed_form_discovery_checks_limits_even_with_a_cached_tag() {
    use crate::limits::MIN_FORM_CONTENT_CHARGE;

    let bytes = inherited_placed_form_pdf("");
    for limits in [
        ResourceLimits::default().with_max_form_depth(2),
        ResourceLimits::default().with_max_operators(2),
        ResourceLimits::default().with_max_form_content_bytes(2 * MIN_FORM_CONTENT_CHARGE),
    ] {
        let doc = PdfDocument::from_bytes_with_limits(bytes.clone(), limits).unwrap();
        assert!(discovers_placed_form(&doc, b"/Warm Do").unwrap());
        assert!(!discovers_placed_form(&doc, b"/Outer Do").unwrap());
    }

    let doc = PdfDocument::from_bytes_with_limits(
        bytes,
        ResourceLimits::default().with_max_form_content_bytes(MIN_FORM_CONTENT_CHARGE - 1),
    )
    .unwrap();
    assert!(!discovers_placed_form(&doc, b"/Warm Do").unwrap());
    assert!(doc.xobject_stream_cache.lock_or_recover().is_empty());
}

#[test]
fn placed_form_discovery_skips_an_oversized_cached_sibling() {
    use crate::limits::MIN_FORM_CONTENT_CHARGE;

    let doc = PdfDocument::from_bytes_with_limits(
        inherited_placed_form_pdf(""),
        ResourceLimits::default().with_max_form_content_bytes(MIN_FORM_CONTENT_CHARGE),
    )
    .unwrap();
    doc.share_decoded_form_stream(ObjectRef::new(8, 0), vec![b' '; MIN_FORM_CONTENT_CHARGE + 1]);
    assert!(discovers_placed_form(&doc, b"/Leaf Do /Warm Do").unwrap());
}

#[test]
fn placed_form_discovery_cancels_before_reusing_a_tag() {
    use std::sync::atomic::AtomicBool;

    let cancelled = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&cancelled);
    let doc = PdfDocument::from_bytes_with_limits(
        inherited_placed_form_pdf(""),
        ResourceLimits::default().with_interrupt(move || signal.load(Ordering::Relaxed)),
    )
    .unwrap();
    assert!(discovers_placed_form(&doc, b"/Warm Do").unwrap());
    cancelled.store(true, Ordering::Relaxed);
    assert!(matches!(
        discovers_placed_form(&doc, b"/Warm Do"),
        Err(crate::Error::Cancelled)
    ));
}
