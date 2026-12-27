//! A show that starts at the pen continues the word (GH#2664): a `Tm` that changes only the horizontal
//! scale (rule B), and a `Td` with no line move between two `TJ` arrays that mark their word spaces with
//! offsets (rule C). The fixtures follow the design lane's generator: each glyph position comes from the
//! Adobe standard-14 metrics, as a producer that lays out from the same metrics would write it. ~keep

use super::super::*;
use super::extraction_and_rotation::create_test_font;

const Y: f32 = 600.0;

fn std_font(name: &str) -> FontInfo {
    let mut font = create_test_font();
    font.base_font = name.to_string();
    font
}

/// Times-Roman with a `/Widths` array that copies the Adobe metrics.
fn widths_font() -> FontInfo {
    let bare = create_test_font();
    let mut font = create_test_font();
    font.widths = Some((32u32..=126).map(|code| bare.get_glyph_width(code as u16)).collect());
    font.first_char = Some(32);
    font.last_char = Some(126);
    font
}

/// The advance of `text` in thousandths of an em.
fn units(font: &FontInfo, text: &str) -> f32 {
    text.bytes().map(|b| font.get_glyph_width(u16::from(b))).sum()
}

fn extract(font: FontInfo, stream: &str) -> Vec<TextSpan> {
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), font);
    let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
    assert!(!spans.is_empty(), "the stream produced no spans: {stream}");
    spans
}

/// The page text with a space between the runs and its whitespace collapsed: a word that two runs
/// hold is split here, as the word assembly splits it.
fn words(spans: &[TextSpan]) -> String {
    let text = spans.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The spans separated by `|`, to show where the runs end.
fn runs(spans: &[TextSpan]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("|")
}

/// One show of a [`Line`]: `Tm a 0 c d x y` under `1 Tf`. Without `x` the show starts `gap` points after
/// the pen; without `d` it keeps the line height of the first show, as the producer does.
#[derive(Clone)]
struct Show<'a> {
    text: &'a str,
    a: f32,
    x: Option<f32>,
    gap: f32,
    d: Option<f32>,
    tc: f32,
    c: f32,
    y: f32,
}

impl Default for Show<'_> {
    fn default() -> Self {
        Show {
            text: "",
            a: 9.1,
            x: None,
            gap: 0.0,
            d: None,
            tc: 0.0,
            c: 0.0,
            y: Y,
        }
    }
}

fn at(text: &str, a: f32, x: f32) -> Show<'_> {
    Show {
        text,
        a,
        x: Some(x),
        ..Show::default()
    }
}

fn after(text: &str, a: f32, gap: f32) -> Show<'_> {
    Show {
        text,
        a,
        gap,
        ..Show::default()
    }
}

/// A run of shows in one `BT`, each under its own text matrix.
struct Line {
    font: FontInfo,
    ops: Vec<String>,
    pen: f32,
    d0: Option<f32>,
}

impl Line {
    fn new(font: FontInfo) -> Self {
        Line {
            font,
            ops: vec!["BT /F1 1 Tf".to_string()],
            pen: 0.0,
            d0: None,
        }
    }

    fn show(mut self, show: Show<'_>) -> Self {
        let x = show.x.unwrap_or(self.pen + show.gap);
        let d0 = *self.d0.get_or_insert(show.a);
        let d = show.d.unwrap_or(d0);
        let Show { text, a, tc, c, y, .. } = show;
        self.ops.push(format!(
            "{tc:.4} Tc {a:.4} 0 {c:.4} {d:.4} {x:.4} {y:.4} Tm ({text}) Tj"
        ));
        // ISO 32000-1 9.4.4: tx = (w0 * Tfs + Tc) * Th per glyph, Tfs = 1, Th = 1, then scaled by a. ~keep
        self.pen = x + (units(&self.font, text) / 1000.0 + tc * text.len() as f32) * a;
        self
    }

    fn end(&self) -> String {
        format!("{} ET", self.ops.join(" "))
    }
}

fn times() -> Line {
    Line::new(create_test_font())
}

// ---- Rule B: only `a` changes and the show starts within the band before the pen. ~keep

#[test]
fn b01_stretched_show_that_overlaps_the_pen_continues_the_word() {
    let line = times()
        .show(at("City/Neare", 9.1, 100.0))
        .show(after("st ", 9.381, -0.28))
        .show(after("Community", 9.1, 0.0));
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(words(&spans), "City/Nearest Community", "{}", runs(&spans));
}

#[test]
fn b02_stretched_show_exactly_at_the_pen_continues_the_word() {
    let line = times()
        .show(at("Coastal ", 9.1, 100.0))
        .show(after("Perm", 9.1, 0.0))
        .show(after("it ", 9.186, 0.0));
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(words(&spans), "Coastal Permit", "{}", runs(&spans));
}

#[test]
fn b03_character_spacing_counts_in_the_pen() {
    let line = times()
        .show(Show {
            tc: 0.027,
            ..at("Perm", 9.1, 100.0)
        })
        .show(Show {
            tc: 0.027,
            ..after("it ", 9.186, -0.43)
        });
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(words(&spans), "Permit", "{}", runs(&spans));
}

#[test]
fn b04_shrunk_show_continues_the_word() {
    let line = times()
        .show(at("terr", 9.381, 100.0))
        .show(after("ace, second", 9.1, -0.16));
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(words(&spans), "terrace, second", "{}", runs(&spans));
}

#[test]
fn b05_overlap_at_the_band_edge_continues_the_word() {
    let line = times()
        .show(at("Water Sup", 9.1, 100.0))
        .show(after("ply", 9.605, -0.49));
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(words(&spans), "Water Supply", "{}", runs(&spans));
}

/// The later advances must scale by the new `a`, or the third pen reads 4 points off. ~keep
#[test]
fn b06_three_stretched_shows_make_one_word() {
    let line = times()
        .show(at("Char", 9.1, 100.0))
        .show(after("acteristical", 10.01, -0.2))
        .show(after("ly", 9.6, -0.2));
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(words(&spans), "Characteristically", "{}", runs(&spans));
}

#[test]
fn b07_real_gap_after_a_shrunk_show_stays_a_space() {
    let line = times()
        .show(at("Pre", 10.01, 100.0))
        .show(after("determined", 9.1, -0.2))
        .show(after("rules", 9.6, 2.5));
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(words(&spans), "Predetermined rules", "{}", runs(&spans));
}

/// The flushed run is as wide as its glyphs: a 1.6 point gap to the next `BT` is a space. ~keep
#[test]
fn b08_run_restated_in_the_new_unit_keeps_its_width() {
    let line = times()
        .show(at("Pre", 10.01, 100.0))
        .show(after("determined", 9.1, -0.2));
    let stream = format!(
        "{} BT /F1 9.1 Tf 1 0 0 1 {:.4} {Y} Tm (rules) Tj ET",
        line.end(),
        line.pen + 1.6
    );
    let spans = extract(create_test_font(), &stream);
    assert_eq!(words(&spans), "Predetermined rules", "{}", runs(&spans));
    let run = spans
        .iter()
        .find(|s| s.text.starts_with("Predetermined"))
        .expect("the run");
    let right = run.bbox.x + run.bbox.width;
    assert!(
        (right - line.pen).abs() < 0.05,
        "run ends at {right}, the pen is at {}",
        line.pen
    );
}

/// Each glyph of the restated run keeps its own width: the glyphs of the first show were measured in the
/// old unit, and the flush in the new unit gives them the width they have on the page. ~keep
#[test]
fn b12_restated_run_keeps_the_width_of_each_glyph() {
    let font = create_test_font();
    let line = times()
        .show(at("Pre", 10.01, 100.0))
        .show(after("determined", 9.1, -0.2));
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(words(&spans), "Predetermined", "{}", runs(&spans));
    let run = spans
        .iter()
        .find(|s| s.text.starts_with("Predetermined"))
        .expect("the run");
    assert_eq!(run.char_widths.len(), run.text.chars().count(), "{}", runs(&spans));
    let p = units(&font, "P") / 1000.0 * 10.01;
    let d = units(&font, "d") / 1000.0 * 9.1;
    assert!(
        (run.char_widths[0] - p).abs() < 0.01,
        "the P of the first show is {} wide, its glyph is {p}",
        run.char_widths[0]
    );
    assert!(
        (run.char_widths[3] - d).abs() < 0.01,
        "the d of the second show is {} wide, its glyph is {d}",
        run.char_widths[3]
    );
}

#[test]
fn b09_pen_jump_inside_the_run_then_a_stretched_show() {
    let line = times()
        .show(at("Alpha:Bravo ", 9.1, 120.0))
        .show(at("Char", 9.1, 290.0))
        .show(after("lie", 9.373, -0.28));
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(words(&spans), "Alpha:Bravo Charlie", "{}", runs(&spans));
}

#[test]
fn b10_font_size_in_tf_under_a_unit_matrix() {
    let font = create_test_font();
    let tail_x = 290.0 + units(&font, "Char") / 1000.0 * 9.1 - 0.28;
    let stream = format!("BT /F1 9.1 Tf 1 0 0 1 290 {Y} Tm (Char) Tj 1.03 0 0 1 {tail_x:.4} {Y} Tm (lie) Tj ET");
    let spans = extract(font, &stream);
    assert_eq!(words(&spans), "Charlie", "{}", runs(&spans));
}

/// The band is in user space: under a CTM of 0.5 a text-space overlap of 0.56 is 0.28 points. ~keep
#[test]
fn b11_band_is_measured_in_user_space() {
    let line = times().show(at("Neare", 18.2, 200.0)).show(after("st ", 18.762, -0.56));
    let stream = format!("q 0.5 0 0 0.5 0 300 cm {} Q", line.end());
    let spans = extract(create_test_font(), &stream);
    assert_eq!(words(&spans), "Nearest", "{}", runs(&spans));
}

// ---- Outside rule B: the behaviour of the PR base. ~keep

#[test]
fn n01_overlap_beyond_the_band_does_not_continue() {
    let line = times().show(at("Plann", 9.1, 100.0)).show(after("ed", 9.247, -0.92));
    let spans = extract(create_test_font(), &line.end());
    assert!(!words(&spans).contains("Planned"), "{}", runs(&spans));
}

#[test]
fn n02_word_gap_after_a_space_glyph_stays_a_space() {
    let line = times().show(at("Plan ", 9.1, 100.0)).show(after("area", 9.381, 2.5));
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(words(&spans), "Plan area", "{}", runs(&spans));
}

#[test]
fn n03_word_gap_without_a_space_glyph_stays_a_space() {
    let line = times().show(at("Plan", 9.1, 100.0)).show(after("area", 9.381, 2.5));
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(words(&spans), "Plan area", "{}", runs(&spans));
}

#[test]
fn n04_small_positive_gap_goes_to_the_merge_with_the_raw_gap() {
    let line = times().show(at("Econo", 9.1, 100.0)).show(after("mic", 9.167, 0.09));
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(words(&spans), "Economic", "{}", runs(&spans));
}

#[test]
fn n05_line_height_change_does_not_continue() {
    let line = times().show(at("Plan", 9.1, 100.0)).show(Show {
        d: Some(9.4),
        ..after("Area", 9.381, -0.28)
    });
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(words(&spans), "Plan Area", "{}", runs(&spans));
}

#[test]
fn n06_baseline_move_does_not_continue() {
    let line = times().show(at("Neare", 9.1, 100.0)).show(Show {
        y: Y + 6.0,
        ..after("st", 9.381, -0.28)
    });
    let spans = extract(create_test_font(), &line.end());
    assert!(!words(&spans).contains("Nearest"), "{}", runs(&spans));
}

#[test]
fn n07_skew_change_does_not_continue() {
    let line = times().show(at("Plan", 9.1, 100.0)).show(Show {
        c: 1.0,
        ..after("Area", 9.381, -0.28)
    });
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(words(&spans), "Plan Area", "{}", runs(&spans));
}

#[test]
fn n08_font_with_widths_joins_at_the_merge() {
    let line = Line::new(widths_font())
        .show(at("Neare", 9.1, 100.0))
        .show(after("st", 9.381, -0.28));
    let spans = extract(widths_font(), &line.end());
    assert_eq!(words(&spans), "Nearest", "{}", runs(&spans));
}

/// A font with fallback widths has a run wider than the Adobe pen: the stretched show is far behind
/// the pen, outside the band. ~keep
#[test]
fn n09_fallback_width_font_is_outside_the_band() {
    let line = times().show(at("Char", 9.1, 100.0)).show(after("lie", 9.373, -0.28));
    let spans = extract(std_font("InventedSans"), &line.end());
    assert!(!words(&spans).contains("Charlie"), "{}", runs(&spans));
}

/// A `BT` per table cell, the next cell 0.44 points early (the round 4 regression). ~keep
#[test]
fn n10_cells_in_their_own_bt_keep_their_space() {
    let font = std_font("Helvetica");
    let first = "U.S. Plans";
    let second_x = 100.0 + units(&font, first) / 1000.0 * 9.64 - 0.44;
    let stream = format!(
        "BT /F1 9.64 Tf 1 0 0 1 100 {Y} Tm ({first}) Tj ET \
         BT /F1 9.64 Tf 1 0 0 1 {second_x:.4} {Y} Tm (Non-U.S. Plans) Tj ET"
    );
    let spans = extract(font, &stream);
    assert_eq!(words(&spans), "U.S. Plans Non-U.S. Plans", "{}", runs(&spans));
}

/// Integer `TD` moves after plain shows (the round 4 regression): `table` is 26.68 wide, the move 26. ~keep
#[test]
fn n11_integer_td_moves_after_plain_shows_keep_their_spaces() {
    let font = std_font("Helvetica");
    let the = (units(&font, "the") / 1000.0 * 12.0 + 1.32).round();
    let table = (units(&font, "table") / 1000.0 * 12.0) as i32;
    let stream =
        format!("BT /F1 12 Tf 100 {Y} Td (the) Tj {the} 0 TD (aidof) Tj 28 0 TD (table) Tj {table} 0 TD (II) Tj ET");
    let spans = extract(font, &stream);
    assert_eq!(words(&spans), "the aidof table II", "{}", runs(&spans));
}

#[test]
fn n12_origin_before_the_run_start_does_not_continue() {
    // A run narrower than the band (a period at 1 pt) puts an origin before its start inside the band
    // of its pen. The run continues only forward of its start, as the unchanged-matrix case does. ~keep
    let line = times().show(at(".", 1.0, 100.0)).show(at("x", 1.5, 99.9));
    let spans = extract(create_test_font(), &line.end());
    assert_eq!(spans.len(), 2, "{}", runs(&spans));
}

// ---- Rule C: a `TJ` with word offsets, a `Td` with ty 0 back to the pen, the next `TJ`. ~keep

#[derive(Clone, Copy)]
enum El {
    S(&'static str),
    O(i32),
}
use El::{O, S};

struct Seam {
    gap: f32,
    mv: &'static str,
    ty: f32,
    size: f32,
    new_bt: bool,
}

impl Default for Seam {
    fn default() -> Self {
        Seam {
            gap: -0.01,
            mv: "Td",
            ty: 0.0,
            size: 10.0,
            new_bt: false,
        }
    }
}

fn array(els: &[El]) -> String {
    let body: Vec<String> = els
        .iter()
        .map(|e| match e {
            S(s) => format!("({s})"),
            O(o) => o.to_string(),
        })
        .collect();
    format!("[{}] TJ", body.join(" "))
}

/// The pen after the array `els` under `size`, in points from the start of the line.
fn advance(font: &FontInfo, els: &[El], size: f32) -> f32 {
    let units: f32 = els
        .iter()
        .map(|e| match e {
            S(s) => units(font, s),
            O(o) => -(*o as f32),
        })
        .sum();
    units / 1000.0 * size
}

/// Two `TJ` arrays; the second starts `gap` points after the pen the first one leaves.
fn tj_seam(font: &FontInfo, first: &[El], second: &[El], seam: Seam) -> String {
    let Seam {
        gap,
        mv,
        ty,
        size,
        new_bt,
    } = seam;
    let adv = advance(font, first, size);
    let head = format!("BT /F1 {size} Tf 100 {Y} Td {}", array(first));
    if new_bt {
        // A new `BT` starts at the identity, so the move is from the page origin. ~keep
        let x = 100.0 + adv + gap;
        return format!("{head} ET BT /F1 {size} Tf {x:.4} {Y} Td {} ET", array(second));
    }
    // `Td` moves from the start of the line (ISO 32000-1 9.4.2). ~keep
    let tx = adv + gap;
    format!("{head} {tx:.4} {ty} {mv} {} ET", array(second))
}

const QUICK: [El; 5] = [S("The"), O(-278), S("quick"), O(-278), S("bro")];
const WN_FOX: [El; 3] = [S("wn"), O(-278), S("fox")];
/// A seam whose second array starts with a capital: a lower-case letter before an upper-case one is a
/// word start, so a seam the pen rules do not join keeps its space where a lower-case start would be
/// glued by the standard-font metrics. ~keep
const QUICK_BROWN: [El; 5] = [S("The"), O(-278), S("quick"), O(-278), S("brown")];
const FOX_JUMPS: [El; 3] = [S("Fox"), O(-278), S("jumps")];
/// The lower-case tail the pen rule joins onto `QUICK_BROWN`: "brownie". ~keep
const IE_JUMPS: [El; 3] = [S("ie"), O(-278), S("jumps")];

fn helvetica_seam(first: &[El], second: &[El], seam: Seam) -> Vec<TextSpan> {
    let font = std_font("Helvetica");
    let stream = tj_seam(&font, first, second, seam);
    extract(font, &stream)
}

#[test]
fn c01_td_back_to_the_pen_between_two_arrays_continues_the_word() {
    let spans = helvetica_seam(&QUICK, &WN_FOX, Seam::default());
    assert_eq!(words(&spans), "The quick brown fox", "{}", runs(&spans));
}

#[test]
fn c01_under_a_half_ctm() {
    let font = std_font("Helvetica");
    let stream = format!(
        "q 0.5 0 0 0.5 0 300 cm {} Q",
        tj_seam(&font, &QUICK, &WN_FOX, Seam::default())
    );
    let spans = extract(font, &stream);
    assert_eq!(words(&spans), "The quick brown fox", "{}", runs(&spans));
}

#[test]
fn c02_overlap_inside_the_band_continues_the_word() {
    let spans = helvetica_seam(
        &QUICK,
        &WN_FOX,
        Seam {
            gap: -0.22,
            ..Seam::default()
        },
    );
    assert_eq!(words(&spans), "The quick brown fox", "{}", runs(&spans));
}

#[test]
fn c03_td_with_leading_moves_the_pen_as_td_does() {
    let spans = helvetica_seam(
        &QUICK,
        &WN_FOX,
        Seam {
            mv: "TD",
            ..Seam::default()
        },
    );
    assert_eq!(words(&spans), "The quick brown fox", "{}", runs(&spans));
}

#[test]
fn c03b_zero_leading_offset_keeps_the_pen_continuation() {
    let spans = helvetica_seam(&QUICK_BROWN, &[O(0), S("Fox"), O(-278), S("jumps")], Seam::default());
    assert_eq!(words(&spans), "The quick brownFox jumps", "{}", runs(&spans));
}

#[test]
fn c04_word_offset_that_ends_the_first_array_is_a_space() {
    let first = [S("The"), O(-278), S("quick"), O(-278), S("brown"), O(-278)];
    let spans = helvetica_seam(&first, &[S("fox")], Seam::default());
    assert_eq!(words(&spans), "The quick brown fox", "{}", runs(&spans));
}

#[test]
fn c05_word_offset_that_starts_the_second_array_is_a_space() {
    let first = [S("The"), O(-278), S("quick"), O(-278), S("brown")];
    let spans = helvetica_seam(&first, &[O(-278), S("fox")], Seam::default());
    assert_eq!(words(&spans), "The quick brown fox", "{}", runs(&spans));
}

#[test]
fn c06_positive_gap_at_the_seam_is_a_space() {
    let spans = helvetica_seam(
        &QUICK,
        &WN_FOX,
        Seam {
            gap: 2.5,
            ..Seam::default()
        },
    );
    assert_eq!(words(&spans), "The quick bro wn fox", "{}", runs(&spans));
}

/// A `TJ` with no word offset: the class of a page that moves the line with `TD` after plain shows. ~keep
#[test]
fn c07_array_without_a_word_offset_does_not_continue() {
    let spans = helvetica_seam(&[S("Thequick"), O(-20), S("brown")], &[S("Fox")], Seam::default());
    assert_eq!(words(&spans), "Thequickbrown Fox", "{}", runs(&spans));
}

/// The next array in a `BT` of its own: the class of a table whose cells overlap by a hair. ~keep
#[test]
fn c08_next_array_in_its_own_bt_does_not_continue() {
    let spans = helvetica_seam(
        &QUICK_BROWN,
        &FOX_JUMPS,
        Seam {
            new_bt: true,
            ..Seam::default()
        },
    );
    assert_eq!(words(&spans), "The quick brown Fox jumps", "{}", runs(&spans));
}

/// The next array in a `BT` of its own that first moves to the line and then along it: the seam ends
/// at the `ET`, so the second `Td` with no line move finds none. ~keep
#[test]
fn c08_second_move_in_a_new_bt_does_not_continue() {
    let font = std_font("Helvetica");
    let tx = advance(&font, &QUICK_BROWN, 10.0) - 0.01;
    let stream = format!(
        "BT /F1 10 Tf 100 {Y} Td {} ET BT /F1 10 Tf 100 {Y} Td {tx:.4} 0 Td {} ET",
        array(&QUICK_BROWN),
        array(&FOX_JUMPS)
    );
    let spans = extract(font, &stream);
    assert_eq!(words(&spans), "The quick brown Fox jumps", "{}", runs(&spans));
}

#[test]
fn c09_td_to_the_next_line_does_not_continue() {
    let spans = helvetica_seam(
        &QUICK,
        &WN_FOX,
        Seam {
            ty: -12.0,
            ..Seam::default()
        },
    );
    assert!(runs(&spans).contains("bro|wn"), "{}", runs(&spans));
}

#[test]
fn c09_td_with_a_small_line_move_does_not_continue() {
    let spans = helvetica_seam(
        &QUICK_BROWN,
        &FOX_JUMPS,
        Seam {
            ty: 0.1,
            ..Seam::default()
        },
    );
    assert_eq!(words(&spans), "The quick brown Fox jumps", "{}", runs(&spans));
}

/// The side table is reset at each span extraction. The second stream puts a span at the sequence
/// and x of the first stream's marked span, under a small line move; a stale mark would join it. ~keep
#[test]
fn c12_a_pen_mark_does_not_outlive_its_extraction() {
    let font = std_font("Helvetica");
    let marked = tj_seam(&font, &QUICK_BROWN, &IE_JUMPS, Seam::default());
    let moved = tj_seam(
        &font,
        &QUICK_BROWN,
        &FOX_JUMPS,
        Seam {
            ty: 0.1,
            ..Seam::default()
        },
    );
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), font);
    let first = extractor.extract_text_spans(marked.as_bytes()).unwrap();
    assert_eq!(words(&first), "The quick brownie jumps", "{}", runs(&first));
    let second = extractor.extract_text_spans(moved.as_bytes()).unwrap();
    assert_eq!(words(&second), "The quick brown Fox jumps", "{}", runs(&second));
}

/// No `/Widths` and no Adobe metrics: the extractor's pen is the fallback's, not the producer's, so a
/// `Td` back to the extractor's own pen is not read as the producer's seam. ~keep
#[test]
fn c10_fallback_width_font_does_not_continue() {
    let font = std_font("InventedSans");
    let stream = tj_seam(&font, &QUICK, &WN_FOX, Seam::default());
    let spans = extract(font, &stream);
    assert_eq!(words(&spans), "The quick bro wn fox", "{}", runs(&spans));
}

#[test]
fn c11_font_with_widths_joins_at_the_merge() {
    let font = widths_font();
    let stream = tj_seam(&font, &QUICK, &WN_FOX, Seam::default());
    let spans = extract(font, &stream);
    assert_eq!(words(&spans), "The quick brown fox", "{}", runs(&spans));
}

// ---- The round 3 cases: a stretched show in a font with no `/Widths`, and the fallback-width font. ~keep

/// One line in a standard-14 font with no `/Widths`, set the way some form producers write it: a `1 Tf`
/// font under a text matrix that scales it to `size`, a label, a second show far to the right, and the
/// rest of that word in a show of its own that starts 0.28 points before the second show ends.
fn standard_font_split_word_stream(font: &FontInfo, scale: f32, size: f32, far_label: bool) -> String {
    let width = |text: &str| -> f32 {
        let units: f32 = text.bytes().map(|b| font.get_glyph_width(u16::from(b))).sum();
        units / 1000.0 * size * scale
    };
    let start = 290.0;
    let tail_x = start + width("Char") - 0.28;
    let label = if far_label {
        format!("{scale} 0 0 {scale} 120 600 Tm (Alpha:Bravo ) Tj ")
    } else {
        String::new()
    };
    format!(
        "BT /F1 {size} Tf {label}{scale} 0 0 {scale} {start} 600 Tm (Char) Tj {} 0 0 {scale} {tail_x:.3} 600 Tm \
         (lie) Tj ET",
        scale * 1.03
    )
}

/// A show under a text matrix that changes only the horizontal scale and starts 0.28 points before the
/// pen continues the word (GH#2664), also when the run holds a pen jump and the font has no `/Widths`.
#[test]
fn word_split_across_shows_in_a_standard_font_without_widths_stays_whole() {
    for (scale, size, far_label) in [(9.1, 1.0, true), (9.1, 1.0, false), (1.0, 9.1, true), (1.0, 9.1, false)] {
        let font = create_test_font();
        let stream = standard_font_split_word_stream(&font, scale, size, far_label);
        let mut extractor = TextExtractor::new();
        extractor.add_font("F1".to_string(), font);
        let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
        let text = spans.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("|");
        assert!(
            text.ends_with("Charlie"),
            "scale {scale}, size {size}, label {far_label}: {text:?}"
        );
    }
}

/// A font with no `/Widths` and no standard metrics reports the fallback advance, which is wider than
/// its glyphs: an overlap of 0.3 points still holds a word gap, and the merge keeps the space.
#[test]
fn overlap_in_a_font_with_fallback_widths_still_gets_its_space() {
    let mut font = create_test_font();
    font.base_font = "InventedSans".to_string();
    assert!(!font.has_explicit_widths() && !font.has_standard_font_metrics());
    let stream = b"BT /F1 10 Tf 1 0 0 1 72 700 Tm (Alpha) Tj ET BT /F1 10 Tf 1 0 0 1 121.7 700 Tm (Bravo) Tj ET";
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), font);
    let spans = extractor.extract_text_spans(stream).unwrap();
    let text = spans.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("|");
    assert_eq!(text, "Alpha Bravo");
}

#[test]
fn standard_font_metrics_name_the_times_helvetica_and_courier_families() {
    for (name, expected) in [
        ("Times-Roman", true),
        ("ABCDEF+Helvetica-Bold", true),
        ("Courier", true),
        ("Symbol", false),
        ("InventedSans", false),
        ("HelveticaCorp-Custom", false),
    ] {
        let mut font = create_test_font();
        font.base_font = name.to_string();
        assert_eq!(font.has_standard_font_metrics(), expected, "{name}");
    }
}

/// A run of "x" that holds 10 units of text-space width, started by an identity matrix.
fn run_of_width_10() -> TjBuffer {
    let extractor = TextExtractor::new();
    let mut buffer = TjBuffer::new(extractor.state_stack.current(), None, None);
    buffer.unicode.push('x');
    buffer.char_widths.push(10.0);
    buffer.accumulated_width = 10.0;
    buffer
}

/// A restated run keeps the offsets after its last glyph in the unit of its width.
#[test]
fn a_restated_run_restates_its_trailing_offset() {
    let mut buffer = run_of_width_10();
    buffer.trailing_offset = -4.0;
    buffer.restate_width_under_stretched_tm(0.5, 5.0);
    assert_eq!((buffer.accumulated_width, buffer.trailing_offset), (5.0, -2.0));
}

/// The origin of a stretching `Tm` may sit up to two ULPs of its coordinate past the pen and still start
/// at it; three ULPs is a gap.
#[test]
fn stretched_tm_origin_is_at_the_pen_within_two_ulps_and_not_beyond() {
    let buffer = run_of_width_10();
    let pen = 10.0_f32;
    let one = pen.next_up();
    let two = one.next_up();
    let three = two.next_up();
    for (e, expected) in [(pen, true), (one, true), (two, true), (three, false)] {
        assert_eq!(
            TextExtractor::stretched_tm_starts_at_the_pen(&buffer, 2.0, e, -1.0),
            expected,
            "origin {e:?} against the pen {pen:?}"
        );
    }
}

/// A run with no text has no pen to start at, whatever its accumulated width.
#[test]
fn stretched_tm_does_not_start_at_the_pen_of_an_empty_run() {
    let mut buffer = run_of_width_10();
    assert!(TextExtractor::stretched_tm_starts_at_the_pen(&buffer, 2.0, 10.0, -1.0));
    buffer.unicode.clear();
    assert!(!TextExtractor::stretched_tm_starts_at_the_pen(&buffer, 2.0, 10.0, -1.0));
}

#[test]
fn separate_text_objects_break_script_adjacency_at_identical_positions() {
    let extract = |stream: &[u8]| {
        let mut extractor = TextExtractor::new();
        extractor.preserve_script_baselines = true;
        extractor.add_font("F1".to_owned(), create_test_font());
        let spans = extractor.extract_text_spans(stream).unwrap();
        let base = spans.iter().find(|span| span.text == "1").unwrap();
        let suffix = spans.iter().find(|span| span.text == "st").unwrap();
        assert_eq!(base.mcid, None);
        assert_eq!(suffix.mcid, None);
        (base.bbox, suffix.bbox, suffix.sequence == base.sequence + 1)
    };
    let (base, suffix, adjacent) = extract(b"BT /F1 12 Tf 100 700 Td [(1)] TJ /F1 8 Tf 6 4 Td [(st)] TJ ET");
    assert!(adjacent);
    for stream in [
        b"BT /F1 12 Tf 100 700 Td [(1)] TJ ET BT /F1 8 Tf 106 704 Td [(st)] TJ ET".as_slice(),
        b"BT /F1 12 Tf 100 700 Td [(1)] TJ /F1 8 Tf 1 0 0 1 106 704 Tm [(st)] TJ ET".as_slice(),
    ] {
        assert_eq!(extract(stream), (base, suffix, false));
    }
}

/// A mirrored run (`a < 0`) keeps the old path: a `Tm` ten word spaces past its last glyph does not end it, while
/// the same run upright ends there. ~keep
#[test]
fn tm_parts_words_leaves_a_mirrored_run_to_the_old_path() {
    let mut buffer = run_of_width_10();
    buffer.unicode = "xy".to_string();
    buffer.char_widths = vec![5.0, 5.0];
    buffer.cached_font = Some(Arc::new(create_test_font()));
    let e = buffer.start_matrix.e + 40.0;
    assert!(TextExtractor::tm_parts_words(&buffer, e, 10.0), "upright");
    buffer.start_matrix.a = -1.0;
    assert!(!TextExtractor::tm_parts_words(&buffer, e, 10.0), "mirrored");
}

// ---- Two shows in a standard-14 font that overlap by a hair (#3990). ~keep

/// Two shows in separate text objects on one baseline: the second starts `gap` points after the end of
/// the first, which the Adobe metrics of `font` measure. Render mode `mode` applies to both.
fn shows_a_hair_apart(font: FontInfo, size: f32, first: &str, second: &str, gap: f32, mode: u8) -> Vec<TextSpan> {
    let second_x = 100.0 + units(&font, first) / 1000.0 * size + gap;
    let stream = format!(
        "BT /F1 {size} Tf {mode} Tr 1 0 0 1 100 {Y} Tm ({first}) Tj ET \
         BT /F1 {size} Tf {mode} Tr 1 0 0 1 {second_x:.4} {Y} Tm ({second}) Tj ET"
    );
    extract(font, &stream)
}

#[test]
fn h01_overlap_of_a_hair_in_a_standard_font_keeps_the_word_whole() {
    for (first, second, size, gap, whole) in [
        ("inter", "national", 12.0, -0.12, "international"),
        ("bro", "wn", 10.0, -0.01, "brown"),
        ("Neare", "st", 9.1, -0.28, "Nearest"),
    ] {
        let spans = shows_a_hair_apart(std_font("Helvetica"), size, first, second, gap, 0);
        assert_eq!(runs(&spans), whole, "{first}+{second}");
    }
}

#[test]
fn h02_upper_case_then_lower_case_keeps_the_word_whole() {
    let spans = shows_a_hair_apart(std_font("Helvetica"), 10.0, "A", "esthetic", -0.01, 0);
    assert_eq!(runs(&spans), "Aesthetic");
}

#[test]
fn h02b_upper_case_then_upper_case_keeps_the_word_whole() {
    let spans = shows_a_hair_apart(std_font("Helvetica"), 10.0, "NAS", "A", -0.01, 0);
    assert_eq!(runs(&spans), "NASA");
}

/// "Plans" + "Non-U.S." and "table" + "II" are two words that touch: a lower-case letter before an
/// upper-case one starts a word, so the old correction keeps its space. ~keep
#[test]
fn h03_lower_case_then_upper_case_keeps_its_space() {
    for (first, second, gap) in [("table", "II", -0.0156), ("Plans", "Non-U.S.", -0.44)] {
        let spans = shows_a_hair_apart(std_font("Helvetica"), 12.0, first, second, gap, 0);
        assert_eq!(words(&spans), format!("{first} {second}"), "{}", runs(&spans));
    }
}

#[test]
fn h04_a_quarter_em_gap_is_a_word_gap() {
    let spans = shows_a_hair_apart(std_font("Helvetica"), 12.0, "inter", "national", 3.0, 0);
    assert_eq!(words(&spans), "inter national", "{}", runs(&spans));
}

/// A font with fallback widths has a wider run than its glyphs, so its hair of overlap still holds a
/// space: the standard-font rule does not reach it. ~keep
#[test]
fn h05_fallback_width_font_keeps_its_space_at_a_hair_of_overlap() {
    let spans = shows_a_hair_apart(std_font("InventedSans"), 12.0, "inter", "national", -0.12, 0);
    assert_eq!(words(&spans), "inter national", "{}", runs(&spans));
}

/// A hidden text layer (render mode 3) writes each word as its own show at the box of the scan, in a
/// stock font that is not the scan's: two words that the stock font sets a hair apart are still two
/// words. The same two shows drawn visibly are one word. The render mode alone decides. ~keep
#[test]
fn h06_hidden_text_layer_keeps_the_gap_of_two_words() {
    let visible = shows_a_hair_apart(std_font("Helvetica"), 12.0, "flow", "through", -0.34, 0);
    assert_eq!(runs(&visible), "flowthrough");
    let hidden = shows_a_hair_apart(std_font("Helvetica"), 12.0, "flow", "through", -0.34, 3);
    assert_eq!(words(&hidden), "flow through", "{}", runs(&hidden));
}

/// A pair is a pair of the layer only when both shows are in it: a hidden show beside a visible one
/// is not two words of one scan, so the standard metrics measure its gap. ~keep
#[test]
fn h06b_a_hidden_show_beside_a_visible_one_joins_a_hair_of_overlap() {
    let font = std_font("Helvetica");
    let second_x = 100.0 + units(&font, "flow") / 1000.0 * 12.0 - 0.34;
    for (first_mode, second_mode) in [(3, 0), (0, 3)] {
        let stream = format!(
            "BT /F1 12 Tf {first_mode} Tr 1 0 0 1 100 {Y} Tm (flow) Tj ET \
             BT /F1 12 Tf {second_mode} Tr 1 0 0 1 {second_x:.4} {Y} Tm (through) Tj ET"
        );
        let spans = extract(font.clone(), &stream);
        assert_eq!(runs(&spans), "flowthrough", "{first_mode}+{second_mode}");
    }
}

/// A hidden show that opens with a mark is the tail of the word before it: "21083" + "," overlap by a
/// hair and stay one word, while a letter in the same place starts a word. ~keep
#[test]
fn h09b_hidden_show_opening_with_a_mark_joins_the_word_before_it() {
    let mark = shows_a_hair_apart(std_font("Helvetica"), 12.0, "21083", ",", -0.2, 3);
    assert_eq!(runs(&mark), "21083,");
    let letter = shows_a_hair_apart(std_font("Helvetica"), 12.0, "21083", "Public", -0.2, 3);
    assert_eq!(words(&letter), "21083 Public", "{}", runs(&letter));
}

/// Only the first character of the second show decides, not the last: "21083" + ",ab" joins (it opens
/// with a closing mark) and "21083" + "Public," does not (it opens with a letter). ~keep
#[test]
fn h09c_the_opening_character_of_the_second_hidden_show_decides() {
    let joins = shows_a_hair_apart(std_font("Helvetica"), 12.0, "21083", ",ab", -0.2, 3);
    assert_eq!(runs(&joins), "21083,ab");
    let apart = shows_a_hair_apart(std_font("Helvetica"), 12.0, "21083", "Public,", -0.2, 3);
    assert_eq!(words(&apart), "21083 Public,", "{}", runs(&apart));
}

/// A digit opens a word like a letter does when it starts a run of two: "flow" + "2nd" and "21083" +
/// "24" keep the gap. A show of one character is no word, so "flow" + "2" joins. ~keep
#[test]
fn h09d_a_hidden_show_opening_with_a_digit_keeps_the_gap() {
    for (first, second) in [("flow", "2nd"), ("21083", "24")] {
        let spans = shows_a_hair_apart(std_font("Helvetica"), 12.0, first, second, -0.2, 3);
        assert_eq!(words(&spans), format!("{first} {second}"), "{}", runs(&spans));
    }
    let single = shows_a_hair_apart(std_font("Helvetica"), 12.0, "flow", "2", -0.2, 3);
    assert_eq!(runs(&single), "flow2");
}

/// The hidden-layer word break takes "(" as the one opening mark that starts a word: "flow" + "(ab)"
/// keeps its space. Every other mark joins the word before it, as it does at a gap of a word space: a
/// hyphen, a bracket, a brace, a dollar sign, a quote, and the closing ")" and ".". ~keep
#[test]
fn h09e_only_an_opening_parenthesis_starts_a_hidden_word() {
    let apart = shows_a_hair_apart(std_font("Helvetica"), 12.0, "flow", "(ab)", -0.2, 3);
    assert_eq!(words(&apart), "flow (ab)", "{}", runs(&apart));
    for (shown, text) in [
        ("[ab]", "[ab]"),
        ("{ab}", "{ab}"),
        ("-known", "-known"),
        ("$50", "$50"),
        ("\"ab", "\"ab"),
        ("'ab", "'ab"),
        ("\\)ab", ")ab"),
        (".ab", ".ab"),
    ] {
        let spans = shows_a_hair_apart(std_font("Helvetica"), 12.0, "flow", shown, -0.2, 3);
        assert_eq!(runs(&spans), format!("flow{text}"), "flow + {text}");
    }
}

/// A hyphenated word keeps its hyphen at a hair of overlap in a hidden layer, as it does at every
/// gap of a word space: "well" + "-known" at -0.028 em reads "well-known". ~keep
#[test]
fn h09f_a_hidden_hyphenated_word_stays_whole() {
    let spans = shows_a_hair_apart(std_font("Helvetica"), 12.0, "well", "-known", -0.336, 3);
    assert_eq!(runs(&spans), "well-known");
}

/// A hidden layer that shows a word in pieces keeps the pieces joined at a hair of overlap when one side
/// of the seam holds a single letter or digit: "thro" + "u" + "g" + "h" and "t" + "hrough" read
/// "through", and "W." + "hrough" reads "W.hrough" because the "." ends a one-letter tail. ~keep
#[test]
fn h09g_a_hidden_layer_shown_in_one_letter_pieces_stays_whole() {
    let font = std_font("Helvetica");
    for (pieces, whole) in [
        (vec!["thro", "u", "g", "h"], "through"),
        (vec!["t", "hrough"], "through"),
        (vec!["W.", "hrough"], "W.hrough"),
    ] {
        let mut stream = format!("BT /F1 12 Tf 3 Tr 100 {Y} TD ");
        for (index, piece) in pieces.iter().enumerate() {
            if index > 0 {
                let advance = units(&font, pieces[index - 1]) / 1000.0 * 12.0 - 0.05;
                stream.push_str(&format!("{advance:.4} 0 TD "));
            }
            stream.push_str(&format!("({piece}) Tj "));
        }
        stream.push_str("ET");
        let spans = extract(font.clone(), &stream);
        assert_eq!(runs(&spans), whole, "{pieces:?}");
    }
}

/// `letters_font` with the code `z` reading as the two letters `base` and the one after it: a glyph that
/// draws two characters, as a ligature does.
pub(super) fn letters_font_with_a_two_letter_glyph(base: char) -> FontInfo {
    let mut cmap = b"1 begincodespacerange\n<00> <FF>\nendcodespacerange\n26 beginbfchar\n".to_vec();
    for (index, code) in (b'a'..=b'y').enumerate() {
        let letter = u32::from(base) + index as u32;
        cmap.extend_from_slice(format!("<{code:02X}> <{letter:04X}>\n").as_bytes());
    }
    let two = u32::from(base);
    cmap.extend_from_slice(format!("<7A> <{:04X}{:04X}>\n", two, two + 1).as_bytes());
    cmap.extend_from_slice(b"endbfchar\n");
    FontInfo {
        to_unicode: Some(crate::fonts::LazyCMap::new(cmap)),
        ..std_font("Helvetica")
    }
}

/// Helvetica whose codes `a` to `z` read as the 26 letters that start at `base`, so a content stream of
/// ASCII shows letters of another script with the widths of the standard font.
pub(super) fn letters_font(base: char) -> FontInfo {
    let mut cmap = b"1 begincodespacerange\n<00> <FF>\nendcodespacerange\n26 beginbfchar\n".to_vec();
    for (index, code) in (b'a'..=b'z').enumerate() {
        let letter = u32::from(base) + index as u32;
        cmap.extend_from_slice(format!("<{code:02X}> <{letter:04X}>\n").as_bytes());
    }
    cmap.extend_from_slice(b"endbfchar\n");
    FontInfo {
        to_unicode: Some(crate::fonts::LazyCMap::new(cmap)),
        ..std_font("Helvetica")
    }
}

/// `text` as `letters_font(base)` reads it.
fn read_as(text: &str, base: char) -> String {
    text.chars()
        .map(|c| char::from_u32(u32::from(base) + u32::from(c) - u32::from('a')).unwrap())
        .collect()
}

/// The layer's word break takes Latin and Cyrillic letters, which are written with spaces, as two
/// words at a hair of overlap. Letters at or above U+0530, such as Hebrew and Han, are written without
/// spaces or with joining marks, so the pair keeps the merge's own decision and joins. ~keep
#[test]
fn h09h_a_hidden_pair_in_a_script_without_spaces_joins() {
    for (script, base, joins) in [
        ("latin", 'a', false),
        ("cyrillic", '\u{0430}', false),
        ("hebrew", '\u{05D0}', true),
        ("han", '\u{4E00}', true),
    ] {
        let (first, second) = (read_as("flow", base), read_as("through", base));
        let spans = shows_a_hair_apart(letters_font(base), 12.0, "flow", "through", -0.336, 3);
        if joins {
            assert_eq!(runs(&spans), format!("{first}{second}"), "{script}");
        } else {
            assert_eq!(words(&spans), format!("{first} {second}"), "{script}: {}", runs(&spans));
        }
    }
}

/// A part of an e-mail address or a URL never starts a word of the layer, on either side of the seam:
/// "mail@example" + "com" and "http://ab" + "cd" join, and so do "flow" + "user@host" and "flow" +
/// "a/bc". Two plain words in the same place stay apart. ~keep
#[test]
fn h09i_a_hidden_e_mail_or_url_part_joins() {
    for (first, second) in [
        ("mail@example", "com"),
        ("http://ab", "cd"),
        ("flow", "user@host"),
        ("flow", "a/bc"),
    ] {
        let spans = shows_a_hair_apart(std_font("Helvetica"), 12.0, first, second, -0.336, 3);
        assert_eq!(runs(&spans), format!("{first}{second}"), "{first} + {second}");
    }
    let apart = shows_a_hair_apart(std_font("Helvetica"), 12.0, "mail", "example", -0.336, 3);
    assert_eq!(words(&apart), "mail example", "{}", runs(&apart));
}

/// The last character of the first string decides too: a hyphen does not end a word of the layer, so
/// "flow-" + "through" reads "flow-through", while a letter, a digit, or one of `.` `,` `;` `:` `)` in
/// that place keeps the gap. ~keep
#[test]
fn h09j_the_last_character_of_the_first_hidden_show_decides() {
    let font = std_font("Helvetica");
    let hyphen = shows_a_hair_apart(font.clone(), 12.0, "flow-", "through", -0.336, 3);
    assert_eq!(runs(&hyphen), "flow-through");
    for (shown, text) in [
        ("flow.", "flow."),
        ("flow,", "flow,"),
        ("flow;", "flow;"),
        ("flow:", "flow:"),
        ("flow\\)", "flow)"),
        ("flow", "flow"),
        ("flow7", "flow7"),
    ] {
        // `units` counts the escape character of the literal in the position of the second show, so it
        // widens the real gap by its width: take the width off to keep the real gap at -0.336 point.
        let escape = (shown.len() - text.len()) as f32 * units(&font, "\\") / 1000.0 * 12.0;
        let spans = shows_a_hair_apart(font.clone(), 12.0, shown, "through", -0.336 - escape, 3);
        assert_eq!(words(&spans), format!("{text} through"), "{}", runs(&spans));
    }
}

/// The two gaps of a scanned page of a report: a hidden layer, each word set by a `TD` at the integer
/// position of its box in Helvetica 12 pt. "flow" + "through" overlap by 0.34 point and "and" + "nearly"
/// by 0.016 point, each pair in a text object of its own; each pair stays two words. ~keep
#[test]
fn h09_hidden_layer_words_set_by_td_stay_apart() {
    for (stream, apart) in [
        (
            format!("BT /F1 12 Tf 3 Tr 69 {Y} TD (flow) Tj 21 0 TD (through) Tj ET"),
            "flow through",
        ),
        (
            format!("BT /F1 12 Tf 3 Tr 112 {Y} TD (and) Tj 20 0 TD (nearly) Tj ET"),
            "and nearly",
        ),
    ] {
        let spans = extract(std_font("Helvetica"), &stream);
        assert_eq!(words(&spans), apart, "{}", runs(&spans));
    }
}

/// Every seam but lower-case then upper-case joins at a hair of overlap, as `pdftotext` joins it: a
/// full stop, a digit or a capital before the next show is no word start. ~keep
#[test]
fn h07_non_letter_and_capital_seams_join_at_a_hair_of_overlap() {
    for (first, second, whole) in [
        ("end.", "The", "end.The"),
        ("2024", "Jan", "2024Jan"),
        ("NEW", "YORK", "NEWYORK"),
    ] {
        let spans = shows_a_hair_apart(std_font("Helvetica"), 10.0, first, second, -0.01, 0);
        assert_eq!(runs(&spans), whole, "{first}+{second}");
    }
}

/// A font with a `/Widths` array and no standard name has glyph widths of its own, so its hair of
/// overlap is as reliable as a standard font's. Only the explicit widths decide this input. ~keep
#[test]
fn h08_font_with_widths_and_no_standard_name_keeps_the_word_whole() {
    let mut font = widths_font();
    font.base_font = "InventedSans".to_string();
    let spans = shows_a_hair_apart(font, 12.0, "inter", "national", -0.12, 0);
    assert_eq!(runs(&spans), "international");
}
