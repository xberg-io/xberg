//! A turned span that starts inside the span before it by more than the word gap is its own word, as a
//! script drawn beside a turned run is. The break holds for turned left-to-right pairs only: an upright
//! pair and a right-to-left pair keep the reading they had before it. ~keep

use super::*;
use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::layout::TextSpan;

const SIZE: f32 = 10.0;

/// A span of `text`, `width` long, that starts `along` points from (300, 400) on a baseline turned `degrees`.
fn placed(text: &str, degrees: f32, along: f32, width: f32) -> TextSpan {
    let (sin, cos) = degrees.to_radians().sin_cos();
    TextSpan {
        text: text.to_string(),
        bbox: Rect {
            x: 300.0 + along * cos,
            y: 400.0 + along * sin,
            width,
            height: SIZE,
        },
        font_size: SIZE,
        rotation_degrees: degrees,
        ..TextSpan::default()
    }
}

/// Two spans on one baseline turned `degrees`. The second starts 0.3 em before the end of the first,
/// twice the word gap.
fn overlapping_pair(first: &str, second: &str, degrees: f32) -> [TextSpan; 2] {
    [placed(first, degrees, 0.0, 30.0), placed(second, degrees, 27.0, 24.0)]
}

#[test]
fn turned_spans_that_overlap_past_the_word_gap_read_as_two_words() {
    for degrees in [90.0, 270.0, 45.0] {
        assert_eq!(
            assemble_page_text(&overlapping_pair("Lorem", "ipsum", degrees)),
            "Lorem ipsum",
            "{degrees} degrees"
        );
    }
}

#[test]
fn upright_spans_that_overlap_past_the_word_gap_stay_one_word() {
    assert_eq!(
        assemble_page_text(&overlapping_pair("Lorem", "ipsum", 0.0)),
        "Loremipsum"
    );
}

#[test]
fn right_to_left_turned_spans_that_overlap_get_no_space_inside() {
    for degrees in [90.0, 270.0, 45.0] {
        let text = assemble_page_text(&overlapping_pair("שלום", "עולם", degrees));
        assert_eq!(text, "שלוםעולם", "{degrees} degrees");
    }
}
