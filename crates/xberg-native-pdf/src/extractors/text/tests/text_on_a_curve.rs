//! Text set on a curve, one show per glyph: the letters of a word abut, each turned a little from
//! the one before, and a word starts a word gap after the pen with no space glyph drawn. The line
//! reads as one line, in the order of its shows. A page that only looks alike keeps its parts: a
//! dial, a straight turned label, a line with a span drawn inside it. ~keep

use super::super::turned_runs::{FoldMarks, turned_runs, word_starts};
use super::super::*;
use super::extraction_and_rotation::create_test_font;
use super::turned_runs::{ADVANCE, SIZE, extract, span_reading, texts};

/// A word gap of a layout tool that draws no space glyph, in points: 0.4 of the font size. ~keep
const WORD_GAP: f32 = 4.0;

/// One glyph of a path: its turn from the glyph before it, in degrees, and where it starts from
/// the pen that glyph left, in points along and across that glyph's baseline. ~keep
#[derive(Clone, Copy)]
struct Step {
    glyph: char,
    turn: f32,
    along: f32,
    across: f32,
}

/// The steps of `words` on a path that turns `turn` degrees at each glyph: each letter starts at
/// the pen, and the first letter of a word starts `gap` points after it. ~keep
fn steps(words: &[&str], turn: f32, gap: f32) -> Vec<Step> {
    let mut steps = Vec::new();
    for word in words {
        for (index, glyph) in word.chars().enumerate() {
            let first = steps.is_empty();
            steps.push(Step {
                glyph,
                turn: if first { 0.0 } else { turn },
                along: if index == 0 && !first { gap } else { 0.0 },
                across: 0.0,
            });
        }
    }
    steps
}

/// One show per step from `(x, y)` at `degrees`, with the origin and angle of each glyph. The
/// matrix is printed to four digits and the position to two, as many producers print them. ~keep
fn path(start: (f32, f32, f32), steps: &[Step]) -> (String, Vec<(f32, f32, f32)>) {
    let (mut x, mut y, mut degrees) = start;
    let mut stream = String::new();
    let mut origins = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        if index > 0 {
            let (sin, cos) = degrees.to_radians().sin_cos();
            let along = ADVANCE + step.along;
            x += along * cos - step.across * sin;
            y += along * sin + step.across * cos;
        }
        degrees += step.turn;
        let (sin, cos) = degrees.to_radians().sin_cos();
        stream.push_str(&format!(
            "{cos:.4} {sin:.4} {:.4} {cos:.4} {x:.2} {y:.2} Tm ({}) Tj\n",
            -sin, step.glyph
        ));
        origins.push((x, y, degrees));
    }
    (stream, origins)
}

fn read(start: (f32, f32, f32), steps: &[Step]) -> Vec<String> {
    let mut read: Vec<String> = texts(&extract(&path(start, steps).0))
        .into_iter()
        .map(str::to_string)
        .collect();
    read.sort_unstable();
    read
}

const START: (f32, f32, f32) = (200.0, 400.0, 40.0);

#[test]
fn words_on_a_curve_with_no_space_glyph_read_as_one_line() {
    let spans = extract(&path(START, &steps(&["OLD", "MILL", "ROAD"], 4.0, WORD_GAP)).0);
    let line = span_reading(&spans, "OLD MILL ROAD");
    assert_eq!(spans.len(), 1, "{:?}", texts(&spans));
    assert!(
        (line.bbox.x - 200.0).abs() < 0.01 && (line.bbox.y - 400.0).abs() < 0.01,
        "{line:?}"
    );
    assert!((line.rotation_degrees - 40.0).abs() < 0.01, "{line:?}");
}

#[test]
fn words_on_a_curve_through_upright_read_as_one_line() {
    // The glyphs turn from 20 to -20 degrees. The three nearest to upright are read as upright, so
    // their frames are a few degrees off the frames they are drawn in. ~keep
    let read = read((200.0, 400.0, 20.0), &steps(&["OLD", "MILL", "ROAD"], -4.0, WORD_GAP));
    assert_eq!(read, ["OLD MILL ROAD"]);
}

#[test]
fn a_line_that_turns_no_more_than_the_rounding_of_a_matrix_is_no_curve() {
    // Two glyphs of one straight baseline differ by up to a degree. Words on such a baseline, a
    // word gap apart, are separate placements, as on a straight turned baseline. ~keep
    let words = ["OLD", "MILL", "ROAD"];
    assert_eq!(read(START, &steps(&words, 0.9, WORD_GAP)), ["MILL", "OLD", "ROAD"]);
    assert_eq!(read(START, &steps(&words, 1.2, WORD_GAP)), ["OLD MILL ROAD"]);
}

#[test]
fn glyphs_that_turn_more_than_a_ring_of_twelve_are_no_curve() {
    // Twelve glyphs close a ring at 30 degrees a glyph. A sharper turn is a corner, not a curve. ~keep
    let start = (200.0, 400.0, 10.0);
    assert_eq!(read(start, &steps(&["AB", "CD"], 29.0, WORD_GAP)), ["AB CD"]);
    assert_eq!(read(start, &steps(&["AB", "CD"], 31.0, WORD_GAP)), ["AB", "CD"]);
}

#[test]
fn one_turning_pair_of_letters_is_no_curve() {
    // One pair can be a tilted letter beside a straight label. Two pairs say the baseline bends. ~keep
    let mut one_pair = steps(&["AB", "CD"], 0.0, WORD_GAP);
    one_pair[1].turn = 4.0;
    assert_eq!(read(START, &one_pair), ["AB", "CD"]);
    let mut two_pairs = one_pair.clone();
    two_pairs[3].turn = 4.0;
    assert_eq!(read(START, &two_pairs), ["AB CD"]);
}

/// `AB`, then `C`, `D` and `EF` a word gap apart, with `C` starting `gap` points after the pen of
/// `AB`. Only `AB` and `EF` turn, so the line is on a curve only when `C` continues `AB`: then
/// `C D EF` reads as one span, whether the fold joins `AB` to it or reads `gap` as a boundary. ~keep
fn line_with_one_turn_at_each_end(gap: f32) -> Vec<String> {
    let mut line = steps(&["AB", "C", "D", "EF"], 0.0, WORD_GAP);
    line[1].turn = 4.0;
    line[2].along = gap;
    line[5].turn = 4.0;
    read(START, &line)
}

#[test]
fn a_glyph_past_one_font_size_from_the_pen_is_on_another_line() {
    let near = line_with_one_turn_at_each_end(0.95 * SIZE);
    assert!(near.iter().any(|text| text.ends_with("C D EF")), "{near:?}");
    let far = line_with_one_turn_at_each_end(1.05 * SIZE);
    assert_eq!(far, ["AB", "C", "D", "EF"]);
}

#[test]
fn a_glyph_that_starts_before_the_pen_by_more_than_a_letter_gap_is_on_another_line() {
    // `C` turns from `B` and starts before its pen: a kern when it is a letter gap, and then the
    // second turning pair of the line, so `D` reads on the line too. ~keep
    let line = |overlap: f32| {
        let mut line = steps(&["AB", "C", "D"], 0.0, WORD_GAP);
        line[1].turn = 4.0;
        line[2].turn = 4.0;
        line[2].along = -overlap;
        read(START, &line)
    };
    let kerned = line(0.1 * SIZE);
    assert!(kerned.iter().any(|text| text.ends_with("C D")), "{kerned:?}");
    let behind = line(0.2 * SIZE);
    assert!(
        behind.iter().any(|text| text == "C") && behind.iter().any(|text| text == "D"),
        "{behind:?}"
    );
}

#[test]
fn a_word_off_the_baseline_by_more_than_a_quarter_of_the_font_size_starts_another_line() {
    let mut near = steps(&["OLD", "MILL"], 4.0, WORD_GAP);
    near[3].across = 0.2 * SIZE;
    assert_eq!(read(START, &near), ["OLD MILL"]);
    let mut far = near.clone();
    far[3].across = 0.3 * SIZE;
    assert_eq!(read(START, &far), ["MILL", "OLD"]);
}

#[test]
fn letters_a_letter_gap_apart_on_a_curve_read_in_the_order_of_their_shows() {
    // A producer that sets each letter at a pitch of its own leaves no letter at the pen. The file
    // holds no word break, so the line reads as its letters in order. ~keep
    let mut pitched = steps(&["OLDMILL"], 4.0, 0.0);
    for step in pitched.iter_mut().skip(1) {
        step.along = 0.1 * SIZE;
    }
    let line = read(START, &pitched);
    assert_eq!(line.len(), 1, "{line:?}");
    assert_eq!(line[0].replace(' ', ""), "OLDMILL");
    // Past a letter gap the letters are separate signs, as around a dial. ~keep
    for step in pitched.iter_mut().skip(1) {
        step.along = 0.2 * SIZE;
    }
    assert_eq!(read(START, &pitched).len(), 7);
}

#[test]
fn signs_around_a_dial_stay_apart() {
    // Each sign sits at the tangent of the dial, a word gap or more from the sign before it. No two
    // signs are a letter gap apart, so nothing says they are one line. ~keep
    for gap in [WORD_GAP, 0.9 * SIZE, 3.0 * SIZE] {
        let mut dial = steps(&["012345678901234567890123"], 15.0, 0.0);
        for step in dial.iter_mut().skip(1) {
            step.along = gap;
        }
        let read = read((300.0, 500.0, 10.0), &dial);
        assert_eq!(read.len(), 24, "gap {gap}: {read:?}");
    }
}

#[test]
fn a_ring_beside_upright_lines_reads_as_one_line_and_leaves_the_lines_as_they_are() {
    let upright = [
        super::turned_runs::straight("HARBOUR", 100.0, 420.0, 0.0),
        super::turned_runs::straight("BOARD", 100.0, 408.0, 0.0),
        super::turned_runs::straight("LEDGER", 100.0, 396.0, 0.0),
    ]
    .concat();
    let ring = path((160.0, 400.0, 60.0), &steps(&["PAID", "IN", "FULL"], -6.0, WORD_GAP)).0;
    let alone = extract(&upright);
    let beside = extract(&[upright.clone(), ring].concat());
    span_reading(&beside, "PAID IN FULL");
    let upright_spans: Vec<&TextSpan> = beside.iter().filter(|span| span.rotation_degrees == 0.0).collect();
    assert_eq!(upright_spans.len(), alone.len(), "{:?}", texts(&beside));
    for (left, right) in upright_spans.iter().zip(&alone) {
        assert_eq!(left.text, right.text);
        assert_eq!(left.bbox, right.bbox);
    }
}

/// Each glyph of a path as the span the extractor makes of it alone, in the order of the shows:
/// the spans as `turned_runs` gets them. ~keep
fn glyph_spans(steps: &[Step]) -> Vec<TextSpan> {
    show_spans(&path(START, steps).0)
}

/// Each show of `stream`, one to a line, as the span the extractor makes of it alone. ~keep
fn show_spans(stream: &str) -> Vec<TextSpan> {
    stream
        .lines()
        .enumerate()
        .map(|(sequence, show)| {
            let mut spans = extract(&format!("{show}\n"));
            assert_eq!(spans.len(), 1, "{show}");
            let mut span = spans.remove(0);
            span.sequence = sequence;
            span
        })
        .collect()
}

fn runs(spans: &[TextSpan]) -> Vec<Vec<usize>> {
    turned_runs(spans, &vec![FoldMarks::default(); spans.len()])
}

/// `AB CD EF` a word gap apart, each glyph turned `turn` degrees from the glyph before it. ~keep
fn three_words(turn: f32) -> Vec<Step> {
    steps(&["AB", "CD", "EF"], turn, WORD_GAP)
}

/// The runs of `AB CD EF` on a curve when `change` moves or turns `C`, the first glyph of the
/// second word. The line is whole when `C` continues `B`, and ends after `B` when it does not. ~keep
fn runs_with_the_second_word_changed(change: impl Fn(&mut Step)) -> Vec<Vec<usize>> {
    let mut line = three_words(4.0);
    change(&mut line[2]);
    runs(&glyph_spans(&line))
}

const WHOLE_LINE: [&[usize]; 1] = [&[0, 1, 2, 3, 4, 5]];
const LINE_ENDS_AFTER_FIRST_WORD: [&[usize]; 2] = [&[0, 1], &[2, 3, 4, 5]];
const THREE_WORDS: [&[usize]; 3] = [&[0, 1], &[2, 3], &[4, 5]];

#[test]
fn two_turning_pairs_make_a_line_on_a_curve_and_one_does_not() {
    let mut line = three_words(0.0);
    line[1].turn = 4.0;
    assert_eq!(runs(&glyph_spans(&line)), THREE_WORDS);
    line[3].turn = 4.0;
    assert_eq!(runs(&glyph_spans(&line)), WHOLE_LINE);
}

#[test]
fn a_pair_turns_only_past_one_degree() {
    assert_eq!(runs(&glyph_spans(&three_words(0.9))), THREE_WORDS);
    assert_eq!(runs(&glyph_spans(&three_words(1.2))), WHOLE_LINE);
}

#[test]
fn a_pair_turns_only_a_letter_gap_apart_or_nearer() {
    // Every glyph is within reach of the glyph before it, so only the turning pairs decide. ~keep
    let pitched = |gap: f32| {
        let mut line = steps(&["ABCD"], 4.0, 0.0);
        for step in line.iter_mut().skip(1) {
            step.along = gap;
        }
        runs(&glyph_spans(&line))
    };
    assert_eq!(pitched(0.1 * SIZE), [[0, 1, 2, 3]]);
    assert!(pitched(0.2 * SIZE).is_empty());
}

#[test]
fn a_glyph_continues_a_line_on_a_curve_up_to_a_turn_of_thirty_degrees() {
    assert_eq!(runs_with_the_second_word_changed(|c| c.turn = 29.0), WHOLE_LINE);
    assert_eq!(
        runs_with_the_second_word_changed(|c| c.turn = 31.0),
        LINE_ENDS_AFTER_FIRST_WORD
    );
}

#[test]
fn a_glyph_continues_a_line_on_a_curve_up_to_a_quarter_of_the_font_size_across() {
    assert_eq!(runs_with_the_second_word_changed(|c| c.across = 0.2 * SIZE), WHOLE_LINE);
    assert_eq!(
        runs_with_the_second_word_changed(|c| c.across = -0.2 * SIZE),
        WHOLE_LINE
    );
    assert_eq!(
        runs_with_the_second_word_changed(|c| c.across = 0.3 * SIZE),
        LINE_ENDS_AFTER_FIRST_WORD
    );
    assert_eq!(
        runs_with_the_second_word_changed(|c| c.across = -0.3 * SIZE),
        LINE_ENDS_AFTER_FIRST_WORD
    );
}

#[test]
fn a_glyph_continues_a_line_on_a_curve_up_to_a_letter_gap_before_the_pen() {
    assert_eq!(runs_with_the_second_word_changed(|c| c.along = -0.1 * SIZE), WHOLE_LINE);
    assert_eq!(
        runs_with_the_second_word_changed(|c| c.along = -0.2 * SIZE),
        LINE_ENDS_AFTER_FIRST_WORD
    );
}

#[test]
fn a_glyph_continues_a_line_on_a_curve_up_to_one_font_size_after_the_pen() {
    assert_eq!(runs_with_the_second_word_changed(|c| c.along = 0.95 * SIZE), WHOLE_LINE);
    assert_eq!(
        runs_with_the_second_word_changed(|c| c.along = 1.05 * SIZE),
        LINE_ENDS_AFTER_FIRST_WORD
    );
}

#[test]
fn a_show_of_two_glyphs_does_not_continue_a_line_on_a_curve() {
    // `AB`, `C` and `EF` on a curve, with room for a second glyph after `C`. ~keep
    let mut line = steps(&["AB", "C", "EF"], 4.0, 0.2 * SIZE);
    line[3].along = ADVANCE + 0.2 * SIZE;
    let mut spans = glyph_spans(&line);
    assert_eq!(runs(&spans), [[0, 1, 2, 3, 4]]);
    spans[2].text = "CD".to_string();
    spans[2].bbox.width = 2.0 * ADVANCE;
    assert_eq!(runs(&spans), [[0, 1], [3, 4]]);
}

#[test]
fn a_show_of_two_glyphs_is_not_continued_by_a_glyph_on_a_curve() {
    // `CD` is one show. `E` starts a letter gap past it and `EFG` alone turns twice, so `CD` would
    // lead a line on a curve if a whole show could be continued. ~keep
    let mut line = steps(&["AB", "C", "EFG"], 4.0, 0.2 * SIZE);
    line[3].along = ADVANCE + 0.2 * SIZE;
    let mut spans = glyph_spans(&line);
    assert_eq!(runs(&spans), [[0, 1, 2, 3, 4, 5]]);
    spans[2].text = "CD".to_string();
    spans[2].bbox.width = 2.0 * ADVANCE;
    assert_eq!(runs(&spans), [&[0, 1][..], &[3, 4, 5]]);
}

#[test]
fn a_glyph_in_vertical_writing_mode_does_not_end_a_line_on_a_curve() {
    // `ABC` turns twice, so a vertical `D` a word gap after it would join the line if only the
    // glyph before had to be in horizontal writing mode. ~keep
    let mut spans = glyph_spans(&steps(&["ABC", "D"], 4.0, WORD_GAP));
    assert_eq!(runs(&spans), [[0, 1, 2, 3]]);
    spans[3].wmode = 1;
    assert_eq!(runs(&spans), [[0, 1, 2]]);
}

#[test]
fn a_glyph_in_vertical_writing_mode_does_not_continue_a_line_on_a_curve() {
    let mut spans = glyph_spans(&three_words(4.0));
    assert_eq!(runs(&spans), WHOLE_LINE);
    spans[2].wmode = 1;
    assert_eq!(runs(&spans), [[0, 1], [4, 5]]);
}

#[test]
fn a_line_on_a_curve_keeps_its_place_in_content_order() {
    // A straight turned word, a line on a curve, a second straight turned word far from both. ~keep
    let mut line = steps(&["GH", "AB", "CD", "IJ"], 4.0, WORD_GAP);
    line[1].turn = 0.0;
    line[2].along = 5.0 * SIZE;
    line[6].along = 5.0 * SIZE;
    line[7].turn = 0.0;
    assert_eq!(runs(&glyph_spans(&line)), [vec![0, 1], vec![2, 3, 4, 5], vec![6, 7]]);
}

#[test]
fn an_upright_value_after_a_line_on_a_curve_stays_apart() {
    // The value is one show of four glyphs, half a font size past the end of the line. ~keep
    let (mut stream, origins) = path(START, &steps(&["OLD", "MILL"], 4.0, WORD_GAP));
    let (x, y, degrees) = origins[origins.len() - 1];
    let (sin, cos) = degrees.to_radians().sin_cos();
    let reach = ADVANCE + 0.5 * SIZE;
    stream.push_str(&format!(
        "1 0 0 1 {:.2} {:.2} Tm (1250) Tj\n",
        x + reach * cos,
        y + reach * sin
    ));
    let spans = extract(&stream);
    let mut read = texts(&spans);
    read.sort_unstable();
    assert_eq!(read, ["1250", "OLD MILL"]);
}

#[test]
fn a_span_drawn_inside_a_line_on_a_curve_leaves_its_other_words_whole() {
    // The upright digit starts inside the I of MILL, below its baseline. The line cannot fold around
    // it, so each word reads as its own pen joins it, and only the word the digit is in stays apart. ~keep
    let (line, origins) = path(START, &steps(&["OLD", "MILL", "ROAD"], 4.0, WORD_GAP));
    let (x, y, degrees) = origins[4];
    let (sin, cos) = degrees.to_radians().sin_cos();
    let digit = format!(
        "/F1 7 Tf\n1 0 0 1 {:.2} {:.2} Tm (1) Tj\n/F1 {SIZE} Tf\n",
        x + cos + 2.5 * sin,
        y + sin - 2.5 * cos
    );
    let spans = extract(&[line, digit].concat());
    span_reading(&spans, "OLD");
    span_reading(&spans, "ROAD");
    assert!(
        !texts(&spans).iter().any(|text| text.contains("MILL")),
        "{:?}",
        texts(&spans)
    );
}

/// Labels of digits, a word beside a number and labels of letters, each drawn glyph by glyph on
/// a curve, `gap` points apart. ~keep
fn tokens_apart(gap: f32) -> [Vec<String>; 3] {
    [
        read(START, &steps(&["100", "110", "120"], 4.0, gap)),
        read(START, &steps(&["Q1", "2024", "Q2"], 4.0, gap)),
        read(START, &steps(&["JAN", "FEB", "MAR"], 4.0, gap)),
    ]
}

#[test]
fn tokens_on_a_curve_that_a_gap_parts_never_read_as_one() {
    // The fold measures a gap against the space glyph of the font: 0.72 of the font size in
    // Courier. The steps of the line decide here, so a gap of any size past the pen is a break. ~keep
    for gap in [0.02, 0.13, 0.16, 0.30, 0.45, 0.60, 0.95] {
        let [numbers, word_and_number, months] = tokens_apart(gap * SIZE);
        assert_eq!(numbers, ["100 110 120"], "gap {gap}");
        assert_eq!(word_and_number, ["Q1 2024 Q2"], "gap {gap}");
        assert_eq!(months, ["JAN FEB MAR"], "gap {gap}");
    }
}

/// Eight compass labels on a curve, one show per glyph, `gap` of [`SIZE`] apart. Each label is
/// set by the font operator of `faces` at its place in turn; a glyph is 0.6 of its size wide. ~keep
fn compass(faces: [(&str, f32); 2], gap: f32) -> String {
    let (mut x, mut y, mut degrees) = START;
    let mut stream = String::new();
    let mut pen = 0.0;
    for (label, text) in ["N", "NE", "E", "SE", "S", "SW", "W", "NW"].into_iter().enumerate() {
        let (face, size) = faces[label % 2];
        stream.push_str(&format!("/{face} {size} Tf\n"));
        for (index, glyph) in text.chars().enumerate() {
            let (sin, cos) = degrees.to_radians().sin_cos();
            let along = pen + if index == 0 && label > 0 { gap * SIZE } else { 0.0 };
            x += along * cos;
            y += along * sin;
            degrees += if stream.contains("Tj") { 4.0 } else { 0.0 };
            let (sin, cos) = degrees.to_radians().sin_cos();
            stream.push_str(&format!(
                "{cos:.4} {sin:.4} {:.4} {cos:.4} {x:.2} {y:.2} Tm ({glyph}) Tj\n",
                -sin
            ));
            pen = 0.6 * size;
        }
    }
    stream
}

/// What a page with the fonts `F1` (Courier) and `F2` (Courier-Bold) reads from `stream`. ~keep
fn read_two_faces(stream: &str) -> Vec<String> {
    let mut extractor = TextExtractor::new();
    for (name, base_font) in [("F1", "Courier"), ("F2", "Courier-Bold")] {
        let mut font = create_test_font();
        font.base_font = base_font.to_string();
        extractor.add_font(name.to_string(), font);
    }
    let spans = extractor
        .extract_text_spans(format!("BT /F1 {SIZE} Tf\n{stream}ET").as_bytes())
        .unwrap();
    let mut read: Vec<String> = texts(&spans).into_iter().map(str::to_string).collect();
    read.sort_unstable();
    read
}

#[test]
fn labels_in_two_fonts_on_a_curve_that_a_gap_parts_never_read_as_one() {
    // The fold joins a single letter to a letter in another font up to 0.12 of the font size
    // away, as a word that changes font. A label that starts past the pen is no such letter. ~keep
    for gap in [0.05, 0.11] {
        let read = read_two_faces(&compass([("F1", SIZE), ("F2", SIZE)], gap));
        assert_eq!(read, ["N NE E SE S SW W NW"], "gap {gap}");
    }
}

#[test]
fn labels_in_two_sizes_on_a_curve_that_a_gap_parts_never_read_as_one() {
    // The fold joins letters of one font in two sizes up to 1 point apart, as small capitals.
    // A label that starts past the pen is no such letter. ~keep
    for gap in [0.05, 0.09] {
        let read = read_two_faces(&compass([("F1", SIZE), ("F1", 0.8 * SIZE)], gap));
        assert_eq!(read, ["N NE E SE S SW W NW"], "gap {gap}");
    }
}

#[test]
fn a_word_after_a_space_glyph_and_a_gap_on_a_curve_reads_with_one_space() {
    // The space glyph is drawn, and the next word starts past its pen. ~keep
    assert_eq!(read(START, &steps(&["OLD ", "MILL"], 4.0, 0.3 * SIZE)), ["OLD MILL"]);
}

#[test]
fn labels_that_touch_at_the_pen_on_a_curve_read_as_one_word() {
    // A known limit: a label that starts at the pen of the label before it stands where the next
    // letter of a word would. The position does not tell the two apart. ~keep
    assert_eq!(tokens_apart(0.0)[0], ["100110120"]);
}

#[test]
fn letters_at_a_tracking_on_a_curve_read_as_letters_apart() {
    // A known limit: every letter starts 0.1 of the font size after the pen, as single digits
    // around a dial do. The position does not tell the two apart, and digits must not join. ~keep
    let mut tracked = steps(&["OLD"], 4.0, 0.0);
    for step in tracked.iter_mut().skip(1) {
        step.along = 0.1 * SIZE;
    }
    assert_eq!(read(START, &tracked), ["O L D"]);
}

#[test]
fn a_letter_kerned_past_the_pen_on_a_curve_starts_a_word() {
    // A known limit: a kern that moves a letter 0.03 of the font size past the pen, as Chrome
    // and Inkscape set some pairs, stands where a label next to a label does. The position does
    // not tell the two apart, and labels must not join. ~keep
    let mut kerned = steps(&["OLD", "MILL"], 4.0, WORD_GAP);
    kerned[1].along = 0.03 * SIZE;
    assert_eq!(read(START, &kerned), ["O LD MILL"]);
}

#[test]
fn a_letter_kerned_before_the_pen_on_a_curve_starts_no_word() {
    let mut kerned = steps(&["OLD", "MILL"], 4.0, WORD_GAP);
    kerned[1].along = -0.05 * SIZE;
    assert_eq!(read(START, &kerned), ["OLD MILL"]);
}

#[test]
fn a_span_that_a_tj_array_left_at_the_pen_starts_no_word() {
    // `C` starts a word gap after `B`. A `TJ` array that moved the pen there says it is one show. ~keep
    let spans = glyph_spans(&steps(&["AB", "C"], 4.0, WORD_GAP));
    let marked = |continues_pen: bool| {
        let mut run: Vec<(TextSpan, FoldMarks)> =
            spans.iter().cloned().map(|span| (span, FoldMarks::default())).collect();
        run[2].1.continues_pen = continues_pen;
        word_starts(&run)
    };
    assert_eq!(marked(false), [false, false, true]);
    assert_eq!(marked(true), [false, false, false]);
}

#[test]
fn a_show_of_two_glyphs_does_not_end_a_line_on_a_curve() {
    // `E` starts a word gap after `D`. As a show of two glyphs it is a label beside the line. ~keep
    let mut spans = glyph_spans(&steps(&["AB", "CD", "E"], 4.0, WORD_GAP));
    assert_eq!(runs(&spans), [[0, 1, 2, 3, 4]]);
    spans[4].text = "EF".to_string();
    spans[4].bbox.width = 2.0 * ADVANCE;
    assert_eq!(runs(&spans), [[0, 1, 2, 3]]);
}

#[test]
fn a_letter_freed_from_a_broken_line_breaks_the_line_it_starts_inside() {
    // An upright digit starts inside the `A` of `AB C DE`, so that line returns to its words and
    // the lone `C` is in no run. `C` starts inside the `F` of `FG HI JK`, which crosses it at a
    // right angle: that line returns to its words too. `AB` cannot fold around the digit, nor `FG`
    // around `C`. ~keep
    let (first, origins) = path(START, &steps(&["AB", "C", "DE"], 4.0, WORD_GAP));
    let (x, y, degrees) = origins[2];
    let (sin, cos) = (degrees + 90.0).to_radians().sin_cos();
    let (second, _) = path(
        (x - cos, y - sin, degrees + 90.0),
        &steps(&["FG", "HI", "JK"], 4.0, WORD_GAP),
    );
    let (x, y, degrees) = origins[0];
    let (sin, cos) = degrees.to_radians().sin_cos();
    let digit = format!(
        "1 0 0 1 {:.2} {:.2} Tm (1) Tj\n",
        x + cos + 2.5 * sin,
        y + sin - 2.5 * cos
    );
    let crossing = show_spans(&[first.clone(), second.clone()].concat());
    assert_eq!(runs(&crossing), [vec![0, 1, 2, 3, 4], vec![5, 6, 7, 8, 9, 10]]);
    let with_digit = show_spans(&[first, second, digit].concat());
    assert_eq!(runs(&with_digit), [[3, 4], [7, 8], [9, 10]]);
}
