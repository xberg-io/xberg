//! A run of text drawn one glyph per show along a turned or bending baseline is read in its own
//! frame: its glyphs join into words as an upright run's glyphs do, whatever the angles of the other
//! runs on the page. Courier at 10 pt advances 6 pt per glyph, so each fixture places every glyph at
//! the pen the previous glyph left, as a producer that lays out from the font metrics does. ~keep

use super::super::*;
use super::extraction_and_rotation::create_test_font;

const SIZE: f32 = 10.0;
/// The advance of one Courier glyph at [`SIZE`].
const ADVANCE: f32 = 6.0;

fn extract(stream: &str) -> Vec<TextSpan> {
    let mut font = create_test_font();
    font.base_font = "Courier".to_string();
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), font);
    extractor
        .extract_text_spans(format!("BT /F1 {SIZE} Tf\n{stream}ET").as_bytes())
        .unwrap()
}

/// One show per glyph of `word` from `(x, y)`. The glyph at index `i` turns `angle(i)` degrees,
/// and the pen moves one advance along that angle, then `gap` points more after the glyph at
/// index `gap_after`. The matrix is printed to four digits and the position to two, as many
/// producers print them, so an abutting turned glyph lands a few thousandths off the pen.
fn glyph_run(word: &str, x: f32, y: f32, angle: impl Fn(usize) -> f32, gap: (usize, f32)) -> String {
    let (mut x, mut y) = (x, y);
    let mut stream = String::new();
    for (index, glyph) in word.chars().enumerate() {
        let (sin, cos) = angle(index).to_radians().sin_cos();
        stream.push_str(&format!(
            "{cos:.4} {sin:.4} {:.4} {cos:.4} {x:.2} {y:.2} Tm ({glyph}) Tj\n",
            -sin
        ));
        let step = ADVANCE + if index == gap.0 { gap.1 } else { 0.0 };
        x += step * cos;
        y += step * sin;
    }
    stream
}

fn straight(word: &str, x: f32, y: f32, degrees: f32) -> String {
    glyph_run(word, x, y, |_| degrees, (usize::MAX, 0.0))
}

fn texts(spans: &[TextSpan]) -> Vec<&str> {
    spans.iter().map(|span| span.text.trim()).collect()
}

fn span_reading<'a>(spans: &'a [TextSpan], text: &str) -> &'a TextSpan {
    spans
        .iter()
        .find(|span| span.text.trim() == text)
        .unwrap_or_else(|| panic!("no span reads {text:?}: {:?}", texts(spans)))
}

#[test]
fn label_turned_90_between_upright_rows_reads_as_one_word() {
    let stream = [
        straight("NORTHERN", 100.0, 640.0, 0.0),
        straight("VALRIDS", 300.0, 600.0, 90.0),
        straight("BARBARMONT", 250.0, 622.0, 0.0),
    ]
    .concat();
    let spans = extract(&stream);
    let label = span_reading(&spans, "VALRIDS");
    assert_eq!(label.rotation_degrees, 90.0);
    assert!(
        (label.bbox.x - 300.0).abs() < 0.01 && (label.bbox.y - 600.0).abs() < 0.01,
        "{label:?}"
    );
    assert!((label.bbox.width - 7.0 * ADVANCE).abs() < 0.01, "{label:?}");
    span_reading(&spans, "BARBARMONT");
    span_reading(&spans, "NORTHERN");
}

#[test]
fn label_turned_45_reads_as_one_word() {
    let stream = [
        straight("TONEWAY", 200.0, 400.0, 45.0),
        straight("UPRIGHT", 190.0, 420.0, 0.0),
    ]
    .concat();
    let spans = extract(&stream);
    assert_eq!(span_reading(&spans, "TONEWAY").rotation_degrees, 45.0);
    span_reading(&spans, "UPRIGHT");
}

/// The word gap of a run, in points at [`SIZE`]: a gap past this breaks a word. ~keep
const WORD_GAP: f32 = 1.5;

/// The turn from one glyph to the next on a curve, in degrees. Each glyph of a curve has its own matrix, so
/// each is a span of its own, and seven glyphs are the seven spans of a chain that can judge its pitch. ~keep
const CURVE_STEP: f32 = 4.0;

/// A bend that stays a bend at every angle: a turn within 5 degrees of a quadrant snaps to it, so a
/// smaller one would vanish at 90 and 180 degrees. ~keep
const BEND: f32 = 8.0;

/// The angle of the glyph at `index` of a curve that starts at `degrees`. ~keep
fn on_a_curve(degrees: f32) -> impl Fn(usize) -> f32 {
    move |index| degrees + CURVE_STEP * index as f32
}

#[test]
fn a_gap_past_a_word_gap_on_a_turned_baseline_breaks_the_word() {
    // The glyph after the gap starts on the advance line of the glyph before it, so the run goes on
    // through it, and the run writes the gap as a space: one line, two words. The gaps are 0.2, 0.3,
    // 0.45 and 0.7 em at any angle, and the gap that joins two words of one piece of text is not
    // read as two placements. The run is seven spans, as a chain needs to judge a gap by its own
    // pitch, and each glyph turns from the one before, so the buffer joins none of them. ~keep
    for degrees in [35.0, 90.0, 180.0, -50.0] {
        for em in [0.2, 0.3, 0.45, 0.7] {
            let spans = extract(&glyph_run("OLDMILL", 300.0, 300.0, on_a_curve(degrees), (2, em * SIZE)));
            assert_eq!(texts(&spans), ["OLD MILL"], "gap {em} em, {degrees} degrees");
        }
    }
}

#[test]
fn a_word_gap_on_a_turned_baseline_breaks_lowercase_words() {
    // A gap past the run's word gap of 1.5 points is a word break at any width, here between two
    // lowercase words. The line's own bimodal gap test needs three gaps to fire and would break
    // `old mill` on its own, so the line has one gap. The fold's kerning guard does not meet this
    // font: see `two_words_of_a_curve_keep_a_gap_the_kerning_guard_would_swallow`. ~keep
    for degrees in [35.0, 90.0, 180.0, -50.0] {
        for em in [0.16, 0.18, 0.2, 0.3, 0.45, 0.7] {
            let spans = extract(&glyph_run("abcdefg", 300.0, 300.0, on_a_curve(degrees), (1, em * SIZE)));
            assert_eq!(texts(&spans), ["ab cdefg"], "gap {em} em, {degrees} degrees");
        }
    }
}

/// The advance of one Helvetica `a`, `b`, `d`, `e`, `g`, `h`, `n`, `o`, `p`, `q` or `u` at [`SIZE`]. ~keep
const HELVETICA_ADVANCE: f32 = 5.56;

/// `extract` with a proportional font, also known by the name a span carries, its base font, which is the key
/// the fold's kerning guard looks the font up by. Courier is monospace and takes another threshold, and a font
/// known by its resource name only never meets the guard. ~keep
fn extract_with_guard(stream: &str) -> Vec<TextSpan> {
    let mut font = create_test_font();
    font.base_font = "Helvetica".to_string();
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), font.clone());
    extractor.add_font("Helvetica".to_string(), font);
    extractor
        .extract_text_spans(format!("BT /F1 {SIZE} Tf\n{stream}ET").as_bytes())
        .unwrap()
}

/// Two words of five glyphs, one show each, the second `gap_em` past the end of the first along the first's
/// direction and turned `turn` degrees from it, as a producer sets the words of a line on an arc. ~keep
fn two_words_on_an_arc(degrees: f32, turn: f32, gap_em: f32) -> String {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (second_sin, second_cos) = (degrees + turn).to_radians().sin_cos();
    let along = 5.0 * HELVETICA_ADVANCE + gap_em * SIZE;
    let (x, y) = (300.0 + along * cos, 300.0 + along * sin);
    format!(
        "{cos:.4} {sin:.4} {:.4} {cos:.4} 300.00 300.00 Tm (bound) Tj\n{second_cos:.4} {second_sin:.4} {:.4} {second_cos:.4} {x:.2} {y:.2} Tm (hound) Tj\n",
        -sin, -second_sin
    )
}

#[test]
fn two_words_of_a_curve_keep_a_gap_the_kerning_guard_would_swallow() {
    // The gap is 0.2 em. The guard joins two lowercase letters up to 0.21 em at this font (1.5 times half the
    // 0.278 em space), so the gap sits in its band, and the run's word gap is 0.15 em. The turn between the
    // words is a bend at every angle, so the two spans are one run, which judges the gap a word break and
    // must leave it alone. ~keep
    for degrees in [35.0, 90.0, 180.0, -50.0] {
        let spans = extract_with_guard(&two_words_on_an_arc(degrees, BEND, 0.2));
        assert_eq!(texts(&spans), ["bound hound"], "{degrees} degrees");
    }
}

#[test]
fn a_straight_chain_of_six_spans_keeps_its_glyphs_apart_at_an_advance_link() {
    // Each step is a pen advance and a word gap of 2 points, so every link is an advance link and the
    // chain is straight. Six spans are five pairs, too few to judge a pitch: the pen rule decides, as
    // it does without a run, and no glyph joins. ~keep
    for degrees in [35.0, 90.0, 180.0] {
        let spans = extract(&pitched_run("OLDMIL", degrees, 8.0, 0.0));
        let mut read = texts(&spans);
        read.sort_unstable();
        assert_eq!(read, ["D", "I", "L", "L", "M", "O"], "{degrees} degrees");
    }
}

#[test]
fn a_straight_chain_of_seven_spans_keeps_its_advance_links() {
    // The same grid with one more glyph: six pairs can judge a pitch, so the chain is one run. ~keep
    for degrees in [35.0, 90.0, 180.0] {
        let spans = extract(&pitched_run("OLDMILL", degrees, 8.0, 0.0));
        assert_eq!(texts(&spans), ["OLDMILL"], "{degrees} degrees");
    }
}

#[test]
fn a_pen_link_in_a_short_chain_stays_beside_a_straight_advance_link() {
    // A and B meet at the pen, so they are a run of two, whether B turns from A or not. C starts a
    // word gap on from B at B's angle: the straight advance link of a chain of three splits, the
    // pen link stays. At 90 and 180 degrees the buffer joins no glyph, so the straight pair is two
    // spans that only the pen rule keeps together. ~keep
    for (degrees, turn) in [(35.0, BEND), (90.0, BEND), (180.0, BEND), (90.0, 0.0), (180.0, 0.0)] {
        let angle = |index: usize| if index == 0 { degrees } else { degrees + turn };
        let spans = extract(&glyph_run("ABC", 300.0, 300.0, angle, (1, 0.3 * SIZE)));
        let mut read = texts(&spans);
        read.sort_unstable();
        assert_eq!(read, ["AB", "C"], "{degrees} degrees, B turns {turn}");
    }
}

#[test]
fn two_words_across_a_bend_join_and_at_one_angle_stay_apart() {
    // Two words of three glyphs, a word gap apart: at most six spans at any angle, whether the buffer
    // joins the glyphs of a word or not. When the second word turns from the first, the baseline
    // bends at the link: text on an arc, one line. At one angle there is no bend and the chain is
    // too short to judge a pitch, so the two placements stay apart. ~keep
    for degrees in [35.0, 90.0, 180.0] {
        let bent = |index: usize| if index < 3 { degrees } else { degrees + BEND };
        let spans = extract(&glyph_run("OLDMIL", 300.0, 300.0, bent, (2, 0.2 * SIZE)));
        assert_eq!(texts(&spans), ["OLD MIL"], "bent, {degrees} degrees");
        let spans = extract(&glyph_run("OLDMIL", 300.0, 300.0, |_| degrees, (2, 0.2 * SIZE)));
        let mut read = texts(&spans);
        read.sort_unstable();
        assert_eq!(read, ["MIL", "OLD"], "straight, {degrees} degrees");
    }
}

#[test]
fn a_gap_under_a_word_gap_on_a_turned_baseline_keeps_the_word_whole() {
    // A start within the word gap of the pen is kerning and rounding, and an overlap that is a
    // tight pair is no word break either. ~keep
    let cases = [
        (90.0, 0.2),
        (90.0, 0.5),
        (90.0, 1.0),
        (180.0, 1.0),
        (45.0, 1.0),
        (45.0, -1.0),
        (90.0, -0.3),
    ];
    for (degrees, gap) in cases {
        assert!(gap <= WORD_GAP);
        let spans = extract(&glyph_run("OLDMILL", 300.0, 300.0, |_| degrees, (2, gap)));
        assert_eq!(texts(&spans), ["OLDMILL"], "gap {gap}, {degrees} degrees");
    }
}

#[test]
fn a_glyph_past_a_word_away_does_not_continue_the_run() {
    // Past one em of gap, two shows are two placements, such as an axis title and its tick label. ~keep
    for (degrees, gap) in [(90.0, 12.0), (180.0, 15.0), (-30.0, 20.0)] {
        let spans = extract(&glyph_run("OLDMILL", 300.0, 300.0, |_| degrees, (2, gap)));
        let mut read = texts(&spans);
        read.sort_unstable();
        assert_eq!(read, ["MILL", "OLD"], "gap {gap}, {degrees} degrees");
    }
}

#[test]
fn a_glyph_that_starts_far_inside_the_pen_does_not_continue_it() {
    // The glyph after the overlap starts before the pen by more than half an em: it is a separate
    // placement and the run ends there. The overlap is a signed gap. At 90 degrees an overlap of 5.5
    // points or more puts the next glyph within 0.5 points of the one before it across the page, and
    // the text buffer keeps a show that starts within that band of its first as one span, before the
    // fold sees it (measured: start f 312, next f 312.5, the buffer took it). The 90 degree cases
    // stay at 5 points and more, outside the band. ~keep
    let cases = [(90.0, 5.0), (90.0, 8.0), (180.0, 5.5), (45.0, 8.0)];
    for (degrees, overlap) in cases {
        let spans = extract(&glyph_run("OLDMILL", 300.0, 300.0, |_| degrees, (2, -overlap)));
        let mut read = texts(&spans);
        read.sort_unstable();
        assert_eq!(read, ["MILL", "OLD"], "overlap {overlap}, {degrees} degrees");
    }
}

/// One show per glyph of `word` from (300, 300) at `degrees`, each `pitch` points on from the one before,
/// and `gap` points more after the glyph at index 2. A pitch other than [`ADVANCE`] is a grid: the glyphs do
/// not follow their advance. ~keep
fn pitched_run(word: &str, degrees: f32, pitch: f32, gap: f32) -> String {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let mut stream = String::new();
    let mut step = 0.0;
    for (index, glyph) in word.chars().enumerate() {
        stream.push_str(&format!(
            "{cos:.4} {sin:.4} {:.4} {cos:.4} {:.2} {:.2} Tm ({glyph}) Tj\n",
            -sin,
            300.0 + step * cos,
            300.0 + step * sin
        ));
        step += pitch + if index == 2 { gap } else { 0.0 };
    }
    stream
}

#[test]
fn a_grid_that_leaves_a_gap_after_each_glyph_keeps_its_words_whole() {
    // A pitch of 8 points leaves 2 points, a word gap, after every 6 point glyph. The gap is no break
    // where every step is the same: the run breaks a word on the step that exceeds the grid. ~keep
    for degrees in [35.0, 90.0, 180.0] {
        let spans = extract(&pitched_run("OLDMILLTOWN", degrees, 8.0, 0.0));
        assert_eq!(texts(&spans), ["OLDMILLTOWN"], "{degrees} degrees");
    }
}

#[test]
fn a_step_past_the_grid_on_a_fixed_pitch_breaks_the_word() {
    // On the same grid, a step that exceeds it by more than a word gap is a word break: 0.2, 0.3, 0.45
    // and 0.7 em more, as for glyphs that follow their advance. ~keep
    for degrees in [35.0, 90.0, 180.0] {
        for em in [0.2, 0.3, 0.45, 0.7] {
            let spans = extract(&pitched_run("OLDMILLTOWN", degrees, 8.0, em * SIZE));
            assert_eq!(texts(&spans), ["OLD MILLTOWN"], "{em} em more, {degrees} degrees");
        }
    }
}

#[test]
fn a_step_under_a_word_gap_past_the_grid_keeps_the_word_whole() {
    for degrees in [35.0, 90.0] {
        let spans = extract(&pitched_run("OLDMILLTOWN", degrees, 8.0, 0.1 * SIZE));
        assert_eq!(texts(&spans), ["OLDMILLTOWN"], "{degrees} degrees");
    }
}

#[test]
fn two_words_on_a_curve_with_no_two_glyphs_at_one_angle_read_as_one_line() {
    // Seventeen glyphs turn 4 degrees from each other, so the page fold sees seventeen angles. The
    // glyph of each step lies on the advance direction of the one before, and the run reads both
    // words, spaced, in order. The apex glyphs are within the 5 degree snap of upright. ~keep
    let spans = extract(&glyph_run(
        "HILLTOP SUMMITS",
        200.0,
        500.0,
        |index| 4.0 * (7.0 - index as f32),
        (6, 0.3 * SIZE),
    ));
    assert_eq!(texts(&spans), ["HILLTOP SUMMITS"], "{spans:?}");
    assert!(spans[0].rotation_degrees != 0.0, "{spans:?}");
}

#[test]
fn a_glyph_a_hair_off_the_pen_continues_it_at_the_pen() {
    // A glyph that starts within the pen tolerance of the previous glyph's end continues it, on either
    // side of the pen, and the word measures the advances of its glyphs, not the hair between them. ~keep
    let cases = [
        (90.0, -0.09),
        (90.0, -0.05),
        (90.0, 0.05),
        (90.0, 0.09),
        (180.0, -0.05),
        (180.0, 0.05),
        (45.0, -0.05),
        (45.0, 0.05),
    ];
    for (degrees, hair) in cases {
        let spans = extract(&glyph_run("OLDMILL", 300.0, 300.0, |_| degrees, (2, hair)));
        let word = span_reading(&spans, "OLDMILL");
        assert!(
            (word.bbox.width - 7.0 * ADVANCE).abs() < 0.01,
            "hair {hair}, {degrees} degrees: {word:?}"
        );
    }
}

#[test]
fn space_after_a_turned_label_stays_its_own_span() {
    // A tick label shown whole and a space shown at its pen: the space holds no glyph to order,
    // so the label and the space reach the page as they do without a run. ~keep
    let stream = "0 1 -1 0 300 300 Tm (TOP) Tj\n0 1 -1 0 300 318 Tm ( ) Tj\n";
    let spans = extract(stream);
    assert_eq!(
        texts(&spans).iter().filter(|text| !text.is_empty()).count(),
        1,
        "{spans:?}"
    );
    assert!(spans.iter().any(|span| span.text == "TOP"), "{:?}", texts(&spans));
}

#[test]
fn label_on_an_arc_through_upright_reads_as_one_word() {
    // Seven glyphs turn -18 to 18 degrees, 6 a glyph; the middle one is upright. ~keep
    let spans = extract(&glyph_run(
        "HILLTOP",
        200.0,
        500.0,
        |index| 6.0 * (index as f32 - 3.0),
        (usize::MAX, 0.0),
    ));
    let label = span_reading(&spans, "HILLTOP");
    assert!(
        (label.bbox.x - 200.0).abs() < 0.01 && (label.bbox.y - 500.0).abs() < 0.01,
        "{label:?}"
    );
}

#[test]
fn adjacent_lines_of_a_turned_table_stay_apart() {
    let stream = [straight("ROW", 300.0, 500.0, 90.0), straight("ROW", 312.0, 500.0, 90.0)].concat();
    let spans = extract(&stream);
    assert_eq!(texts(&spans), ["ROW", "ROW"], "{spans:?}");
}

#[test]
fn turned_label_drawn_backwards_is_not_joined() {
    // The second glyph is drawn behind the first, against the pen: no run, as on main. ~keep
    let stream = "0 1 -1 0 300 306 Tm (B) Tj\n0 1 -1 0 300 300 Tm (A) Tj\n";
    let spans = extract(stream);
    assert_eq!(spans.len(), 2, "{:?}", texts(&spans));
}

#[test]
fn upright_glyph_runs_are_untouched_by_a_turned_run() {
    let upright = straight("HARBOUR", 100.0, 700.0, 0.0);
    let alone = extract(&upright);
    let beside_turned = extract(&[upright.clone(), straight("SUMMIT", 400.0, 650.0, 90.0)].concat());
    let upright_spans: Vec<&TextSpan> = beside_turned
        .iter()
        .filter(|span| span.rotation_degrees == 0.0)
        .collect();
    assert_eq!(upright_spans.len(), alone.len());
    for (left, right) in upright_spans.iter().zip(&alone) {
        assert_eq!(left.text, right.text);
        assert_eq!(left.bbox, right.bbox);
    }
}

#[test]
fn glyph_at_the_pen_on_another_line_is_not_joined() {
    // B starts exactly where A leaves the pen along the baseline, but a full line to the side of it:
    // a pen continuation stays on one baseline, so two lines never join. ~keep
    let stream = "0 1 -1 0 300 300 Tm (A) Tj\n0 1 -1 0 312 306 Tm (B) Tj\n";
    let spans = extract(stream);
    let mut read = texts(&spans);
    read.sort_unstable();
    assert_eq!(read, ["A", "B"], "{spans:?}");
}

/// The angle of the labels below: a label turned this far drops 2 points over each glyph, more than
/// the width a page line allows, so the page fold alone never joins its glyphs. ~keep
const LABEL_DEGREES: f32 = 20.0;

/// The label `x   + 6x`, one show per glyph with drawn spaces, from (300, 300).
fn spaced_label() -> String {
    spaced_label_at(LABEL_DEGREES)
}

fn spaced_label_at(label_degrees: f32) -> String {
    glyph_run("x   + 6x", 300.0, 300.0, |_| label_degrees, (usize::MAX, 0.0))
}

/// One show of `glyph` at 7 points, drawn after the label and turned `degrees`, at `along` the
/// label's baseline and `across` it, in the label's frame.
fn beside_label(glyph: char, degrees: f32, along: f32, across: f32) -> String {
    beside_label_at(LABEL_DEGREES, glyph, degrees, along, across)
}

fn beside_label_at(label_degrees: f32, glyph: char, degrees: f32, along: f32, across: f32) -> String {
    let (sin, cos) = label_degrees.to_radians().sin_cos();
    let x = 300.0 + along * cos - across * sin;
    let y = 300.0 + along * sin + across * cos;
    let (turn_sin, turn_cos) = degrees.to_radians().sin_cos();
    let matrix = format!("{turn_cos:.4} {turn_sin:.4} {:.4} {turn_cos:.4}", -turn_sin);
    format!("/F1 7 Tf\n{matrix} {x:.2} {y:.2} Tm ({glyph}) Tj\n/F1 {SIZE} Tf\n")
}

/// Whether one span holds the label's first and last signs: the label folded into one run.
fn label_is_folded(spans: &[TextSpan]) -> bool {
    spans
        .iter()
        .any(|span| span.text.contains('x') && span.text.contains('+'))
}

#[test]
fn spaced_label_alone_folds_into_one_span() {
    let spans = extract(&spaced_label());
    assert!(label_is_folded(&spans), "{:?}", texts(&spans));
}

#[test]
fn upright_span_starting_inside_a_turned_label_leaves_it_unfolded() {
    // The subscript starts inside a drawn space of the label. A folded label would put it after
    // the whole label, so the label stays unfolded and the page reads it as it did before runs. ~keep
    let stream = spaced_label() + &beside_label('1', 0.0, 6.3, -2.5);
    let spans = extract(&stream);
    assert!(!label_is_folded(&spans), "{:?}", texts(&spans));
}

#[test]
fn upright_span_starting_inside_a_turned_glyph_leaves_the_label_unfolded() {
    let stream = spaced_label() + &beside_label('1', 0.0, 0.5, -2.5);
    let spans = extract(&stream);
    assert!(!label_is_folded(&spans), "{:?}", texts(&spans));
}

#[test]
fn upright_span_beyond_the_end_of_a_turned_label_leaves_it_folded() {
    let stream = spaced_label() + &beside_label('1', 0.0, 60.0, -2.5);
    let spans = extract(&stream);
    assert!(label_is_folded(&spans), "{:?}", texts(&spans));
}

#[test]
fn upright_span_on_another_line_leaves_a_turned_label_folded() {
    let stream = spaced_label() + &beside_label('1', 0.0, 6.3, -40.0);
    let spans = extract(&stream);
    assert!(label_is_folded(&spans), "{:?}", texts(&spans));
}

#[test]
fn span_turned_with_the_label_starting_inside_it_leaves_it_unfolded() {
    // A subscript below the baseline would land after the whole folded label at any angle. ~keep
    let stream = spaced_label() + &beside_label('1', LABEL_DEGREES, 6.3, -2.5);
    let spans = extract(&stream);
    assert!(!label_is_folded(&spans), "{:?}", texts(&spans));
}

#[test]
fn span_turned_with_the_label_beyond_its_end_leaves_it_folded() {
    let stream = spaced_label() + &beside_label('1', LABEL_DEGREES, 60.0, -2.5);
    let spans = extract(&stream);
    assert!(label_is_folded(&spans), "{:?}", texts(&spans));
}

#[test]
fn span_before_the_start_of_a_turned_label_leaves_it_folded() {
    let stream = spaced_label() + &beside_label('1', 0.0, -20.0, -2.5);
    let spans = extract(&stream);
    assert!(label_is_folded(&spans), "{:?}", texts(&spans));
}

#[test]
fn space_drawn_inside_a_turned_label_leaves_it_folded() {
    // A space holds no glyph to order, so it never keeps a label from folding. ~keep
    let stream = spaced_label() + &beside_label(' ', 0.0, 6.3, -2.5);
    let spans = extract(&stream);
    assert!(label_is_folded(&spans), "{:?}", texts(&spans));
}

#[test]
fn upright_span_above_the_baseline_inside_a_turned_label_leaves_it_unfolded() {
    let stream = spaced_label() + &beside_label('1', 0.0, 6.3, 3.5);
    let spans = extract(&stream);
    assert!(!label_is_folded(&spans), "{:?}", texts(&spans));
}

#[test]
fn span_turned_with_the_label_on_its_baseline_inside_it_leaves_it_folded() {
    // A mark drawn over the label on its baseline is not below it. The positions are printed to two
    // digits, so the mark lands a few thousandths of a point to one side of the baseline or the other.
    // At 45 degrees the label's glyphs stay one show each, so the mark sits beside a glyph of it. ~keep
    for label_degrees in [LABEL_DEGREES, 45.0, 90.0, 135.0] {
        for along in [0.5, 6.3, 13.0, 25.0, 31.0, 37.0] {
            let stream =
                spaced_label_at(label_degrees) + &beside_label_at(label_degrees, '1', label_degrees, along, 0.0);
            let spans = extract(&stream);
            assert!(
                label_is_folded(&spans),
                "{label_degrees} degrees, along {along}: {:?}",
                texts(&spans)
            );
        }
    }
}

/// The page y of the span that reads `1`.
fn mark_y(spans: &[TextSpan]) -> f32 {
    span_reading(spans, "1").bbox.y
}

#[test]
fn mark_turned_with_a_label_keeps_its_drawn_baseline() {
    // The 7 point mark sits 4.95 points above and right of the glyph before it, where an upright
    // superscript would sit after an upright glyph. It is turned, so it stays where it is drawn. ~keep
    let stream = spaced_label_at(45.0) + &beside_label_at(45.0, '1', 45.0, 13.0, 0.0);
    let spans = extract(&stream);
    assert!((mark_y(&spans) - 309.19).abs() < 0.01, "{spans:?}");
}

#[test]
fn turned_mark_after_an_upright_word_keeps_its_drawn_baseline() {
    // The mark turned 45 degrees starts 1 point past the word's end, 3 points above its baseline,
    // where an upright superscript would move onto the word's line. ~keep
    let stream = straight("AREA", 300.0, 300.0, 0.0) + "/F1 7 Tf\n0.7071 0.7071 -0.7071 0.7071 325 303 Tm (1) Tj\n";
    let spans = extract(&stream);
    assert!((mark_y(&spans) - 303.0).abs() < 0.01, "{spans:?}");
}

#[test]
fn script_turned_with_the_label_above_its_baseline_inside_it_leaves_it_folded() {
    // A raised script at the label's angle reads after the label as its own word. ~keep
    let stream = spaced_label() + &beside_label('1', LABEL_DEGREES, 6.3, 3.5);
    let spans = extract(&stream);
    assert!(label_is_folded(&spans), "{:?}", texts(&spans));
}

#[test]
fn script_a_hair_off_the_label_angle_above_its_baseline_leaves_it_folded() {
    let stream = spaced_label() + &beside_label('1', LABEL_DEGREES + 0.5, 6.3, 3.5);
    let spans = extract(&stream);
    assert!(label_is_folded(&spans), "{:?}", texts(&spans));
}

#[test]
fn script_turned_two_degrees_off_the_label_above_its_baseline_leaves_it_unfolded() {
    let stream = spaced_label() + &beside_label('1', LABEL_DEGREES + 2.0, 6.3, 3.5);
    let spans = extract(&stream);
    assert!(!label_is_folded(&spans), "{:?}", texts(&spans));
}

#[test]
fn upright_span_drawn_before_a_turned_label_inside_it_leaves_it_unfolded() {
    let stream = beside_label('1', 0.0, 6.3, 3.5) + &spaced_label();
    let spans = extract(&stream);
    assert!(!label_is_folded(&spans), "{:?}", texts(&spans));
}

#[test]
fn span_in_vertical_writing_mode_inside_a_turned_label_leaves_it_folded() {
    // The same upright span keeps the label unfolded in horizontal writing mode. In vertical mode it
    // never joins a run, and it does not keep one from folding either. ~keep
    let drawn = extract(&(spaced_label() + &beside_label('1', 0.0, 6.3, 3.5)));
    assert!(!label_is_folded(&drawn), "{:?}", texts(&drawn));
    let fold_with_script_mode = |wmode: u8| {
        let mut extractor = TextExtractor::new();
        extractor.spans = drawn.clone();
        for span in extractor.spans.iter_mut().filter(|span| span.text.trim() == "1") {
            span.wmode = wmode;
        }
        extractor.merge_adjacent_spans();
        extractor.spans
    };
    let horizontal = fold_with_script_mode(0);
    assert!(!label_is_folded(&horizontal), "{:?}", texts(&horizontal));
    let vertical = fold_with_script_mode(1);
    assert!(label_is_folded(&vertical), "{:?}", texts(&vertical));
}

#[test]
fn span_inside_one_label_leaves_a_second_label_folded() {
    let second = glyph_run("x   + 6x", 300.0, 400.0, |_| LABEL_DEGREES, (usize::MAX, 0.0));
    let stream = spaced_label() + &second + &beside_label('1', 0.0, 6.3, -2.5);
    let spans = extract(&stream);
    let folded = spans
        .iter()
        .filter(|span| span.text.contains('x') && span.text.contains('+'))
        .count();
    assert_eq!(folded, 1, "{:?}", texts(&spans));
}
