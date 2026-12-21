//! A span keeps the style runs of its letters when the hierarchy pass cuts it, joins it or puts a space in it.

use super::{
    ScriptAttachment, ScriptGeometry, append_span_text, emit_base_with_scripts, grow_style,
    preserve_rtl_structure_boundaries, split_span,
};
use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::layout::{Color, TextSpan, TextStyle, TextStyles};

const RED: Option<[u8; 3]> = Some([255, 0, 0]);
const BLUE: Option<[u8; 3]> = Some([0, 0, 255]);

fn fill(color: Option<[u8; 3]>) -> TextStyle {
    let [r, g, b] = color.map_or([0, 0, 0], |rgb| rgb);
    TextStyle::of_fill(
        Color::new(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0),
        color.is_none(),
    )
}

/// A span of `text` whose letters are coloured by `runs`, each a start letter and a colour.
fn styled(text: &str, x: f32, runs: &[(usize, Option<[u8; 3]>)]) -> TextSpan {
    let letters = text.chars().count();
    let mut style = TextStyles::new(fill(runs[0].1), letters);
    for &(start, color) in &runs[1..] {
        style.restyle(start, fill(color));
    }
    TextSpan {
        text: text.to_string(),
        bbox: Rect::new(x, 700.0, letters as f32 * 10.0, 11.0),
        char_x_offsets: (0..letters).map(|index| x + index as f32 * 10.0).collect(),
        style: Some(style),
        ..TextSpan::default()
    }
}

/// The letter range and colour of each style run of `span`.
fn shape(span: &TextSpan) -> Vec<(usize, usize, Option<[u8; 3]>)> {
    span.style
        .as_ref()
        .expect("the span still holds its style runs")
        .runs()
        .map(|(range, style)| (range.start, range.end, style.color))
        .collect()
}

#[test]
fn a_fragment_of_a_cut_span_keeps_the_style_runs_of_its_letters() {
    let span = styled("abcd", 0.0, &[(0, RED), (2, BLUE)]);

    let fragment = split_span(&span, 1, 3).expect("a fragment");

    assert_eq!(fragment.text, "bc");
    assert_eq!(shape(&fragment), [(0, 1, RED), (1, 2, BLUE)]);
    let tail = split_span(&span, 2, 4).expect("a fragment");
    assert_eq!(shape(&tail), [(0, 2, BLUE)]);
}

#[test]
fn a_joined_span_keeps_the_style_runs_of_both_parts_and_a_part_with_none_drops_them() {
    let mut target = styled("ab", 0.0, &[(0, RED)]);
    append_span_text(&mut target, &styled("cd", 20.0, &[(0, BLUE)]));
    assert_eq!(target.text, "abcd");
    assert_eq!(shape(&target), [(0, 2, RED), (2, 4, BLUE)]);

    let mut bare = styled("ef", 40.0, &[(0, RED)]);
    bare.style = None;
    append_span_text(&mut target, &bare);
    assert!(
        target.style.is_none(),
        "runs that cover only part of the text are dropped"
    );
}

#[test]
fn a_space_put_in_a_span_takes_the_style_of_the_letter_before_it() {
    let mut span = styled("abcd", 0.0, &[(0, RED), (2, BLUE)]);

    span.text.insert(0, ' ');
    grow_style(&mut span, 0, 1);
    assert_eq!(shape(&span), [(0, 3, RED), (3, 5, BLUE)]);

    span.text.insert(3, '[');
    grow_style(&mut span, 3, 1);
    assert_eq!(shape(&span), [(0, 4, RED), (4, 6, BLUE)]);

    span.text.push(']');
    grow_style(&mut span, 6, 1);
    assert_eq!(shape(&span), [(0, 4, RED), (4, 7, BLUE)]);

    grow_style(&mut span, 99, 1);
    assert!(span.style.is_none(), "an insertion past the text drops the runs");
}

#[test]
fn the_space_the_reading_order_puts_between_rtl_spans_keeps_the_runs() {
    let rtl = |text: &str, x: f32, width: f32| {
        let mut span = styled(text, x, &[(0, RED), (2, BLUE)]);
        span.bbox = Rect::new(x, 552.0, width, 11.0);
        span.char_x_offsets.clear();
        span
    };
    let mut spans = vec![rtl("שלבי", 507.0, 37.0), rtl("הבדיקה", 449.0, 54.0)];

    preserve_rtl_structure_boundaries(&mut spans);

    assert_eq!(spans[0].text, "שלבי ");
    assert_eq!(shape(&spans[0]), [(0, 2, RED), (2, 5, BLUE)]);
    assert_eq!(shape(&spans[1]), [(0, 2, RED), (2, 6, BLUE)]);

    let mut gap = vec![rtl("אבגד", 507.0, 37.0), rtl(" ", 500.0, 3.0)];
    gap[1].style = None;
    preserve_rtl_structure_boundaries(&mut gap);
    assert_eq!(gap[0].text, "אבגד ");
    assert_eq!(shape(&gap[0]), [(0, 2, RED), (2, 5, BLUE)]);
}

#[test]
fn a_script_put_back_in_its_base_keeps_the_style_runs_of_its_letters() {
    for (geometry, script_letters) in [
        (ScriptGeometry::Flatten, 2),
        // The table form also wraps the script in two marker characters.
        (ScriptGeometry::FlattenTableScripts, 4),
    ] {
        let base = styled("abcd", 0.0, &[(0, RED), (2, BLUE)]);
        let script = styled("1", 40.0, &[(0, BLUE)]);
        let spans = [base.clone(), script];
        let attachment = ScriptAttachment {
            script_index: 1,
            insertion_index: 2,
            separate_numeric_note: true,
        };
        let mut output = Vec::new();

        emit_base_with_scripts(&base, vec![attachment], &spans, &mut output, geometry);

        assert_eq!(output.len(), 3, "the base is cut round the script");
        assert_eq!(output[0].text, "ab");
        assert_eq!(shape(&output[0]), [(0, 2, RED)]);
        assert!(
            output[1].text.starts_with(' '),
            "the note boundary: {:?}",
            output[1].text
        );
        assert_eq!(shape(&output[1]), [(0, script_letters, BLUE)]);
        assert_eq!(output[2].text, "cd");
        assert_eq!(shape(&output[2]), [(0, 2, BLUE)]);
    }
}
