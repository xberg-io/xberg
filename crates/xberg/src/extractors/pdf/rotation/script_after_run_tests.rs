//! A span that starts inside another span cannot continue it: a script drawn after a folded turned
//! run, on a page that is all turned, stays its own word at every angle. Courier at 9 pt advances
//! 5.4 pt per glyph, so the run of four glyphs is 21.6 pt wide and the script starts after its first
//! glyph, as in a label whose power is drawn after the label. ~keep

use super::*;

const ORIGIN: (f32, f32) = (120.0, 600.0);
const RUN_WIDTH: f32 = 21.6;
const RUN_HEIGHT: f32 = 9.0;
const SCRIPT_HEIGHT: f32 = 6.3;
const SCRIPT_WIDTH: f32 = 3.78;

/// A span at `advance` along the baseline of a run turned `degrees` and `cross` above it, from
/// [`ORIGIN`], in page coordinates.
fn placed(text: &str, degrees: f32, advance: f32, cross: f32, width: f32, height: f32) -> TextSpan {
    let (sin, cos) = degrees.to_radians().sin_cos();
    TextSpan {
        text: text.to_string(),
        x: ORIGIN.0 + advance * cos - cross * sin,
        y: ORIGIN.1 + advance * sin + cross * cos,
        width,
        height,
        rotation_degrees: degrees,
    }
}

fn run(degrees: f32) -> TextSpan {
    placed("AB=0", degrees, 0.0, 0.0, RUN_WIDTH, RUN_HEIGHT)
}

fn script_at(degrees: f32, advance: f32, cross: f32) -> TextSpan {
    placed("T", degrees, advance, cross, SCRIPT_WIDTH, SCRIPT_HEIGHT)
}

fn words(spans: &[TextSpan]) -> Vec<String> {
    repair_rotated_page_text(spans)
        .expect("a page of turned spans is repaired")
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

#[test]
fn script_drawn_after_a_run_is_its_own_word_at_every_angle() {
    for degrees in [90.0, 270.0, 45.0, 30.0] {
        let spans = [run(degrees), script_at(degrees, 5.4, 4.05)];
        let mut read = words(&spans);
        read.sort_unstable();
        assert_eq!(read, ["AB=0", "T"], "{degrees} degrees");
    }
}

#[test]
fn subscripts_drawn_after_a_run_stay_apart_at_every_angle() {
    for degrees in [90.0, 270.0, 45.0, 30.0] {
        let base = placed("x+y=1", degrees, 0.0, 0.0, 27.0, RUN_HEIGHT);
        let spans = [
            base,
            placed("2", degrees, 5.4, -2.25, SCRIPT_WIDTH, SCRIPT_HEIGHT),
            placed("3", degrees, 16.2, -2.25, SCRIPT_WIDTH, SCRIPT_HEIGHT),
        ];
        assert_eq!(words(&spans), ["x+y=1", "2", "3"], "{degrees} degrees");
    }
}

#[test]
fn fragments_that_abut_or_kern_still_join() {
    // The second span starts at the first one's end, and 1.0 pt inside it: a kerning overlap of
    // 0.11 em at 9 pt, under the 0.15 em cutoff. ~keep
    for (overlap, degrees) in [(0.0, 90.0), (1.0, 90.0), (0.0, 45.0), (1.0, 45.0)] {
        let spans = [
            placed("Eng", degrees, 0.0, 0.0, 16.2, RUN_HEIGHT),
            placed("ine", degrees, 16.2 - overlap, 0.0, 16.2, RUN_HEIGHT),
        ];
        assert_eq!(words(&spans), ["Engine"], "overlap {overlap}, {degrees} degrees");
    }
}

#[test]
fn a_start_just_past_the_kerning_overlap_is_a_new_word() {
    // 1.6 pt inside is 0.18 em at 9 pt, past the cutoff. ~keep
    for degrees in [90.0, 45.0] {
        let spans = [
            placed("Eng", degrees, 0.0, 0.0, 16.2, RUN_HEIGHT),
            placed("ine", degrees, 16.2 - 1.6, 0.0, 16.2, RUN_HEIGHT),
        ];
        assert_eq!(words(&spans), ["Eng", "ine"], "{degrees} degrees");
    }
}

#[test]
fn a_span_that_starts_before_the_run_does_not_get_a_word_break_from_the_overlap() {
    // Sorted along the advance axis, a span that starts before the run comes first, so the run
    // that follows it starts after it: only the order decides, and the gap is the usual one. ~keep
    for degrees in [90.0, 45.0] {
        let spans = [
            placed("T", degrees, -8.0, 4.05, SCRIPT_WIDTH, SCRIPT_HEIGHT),
            run(degrees),
        ];
        let mut read = words(&spans);
        read.sort_unstable();
        assert_eq!(read, ["AB=0", "T"], "{degrees} degrees");
    }
}
