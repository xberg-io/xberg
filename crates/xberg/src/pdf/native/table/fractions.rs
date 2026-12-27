//! Join a fraction set as two numbers above and below a drawn bar into one `a/b` run, so a table
//! holds it in one cell instead of splitting it over two rows.

use super::super::math_latex::RawBaselines;
use xberg_native_pdf::elements::PathContent;
use xberg_native_pdf::layout::TextSpan;

/// Thickest stroke or painted bar read as a fraction bar, in points.
const MAX_BAR_THICKNESS_PTS: f32 = 1.5;
/// Numerator baseline above the bar, in ems. An underline sits closer to its text than the lower
/// bound (TeX draws it 0.14 em below the baseline), and TeX raises a script-size numerator 0.2 em.
const NUMERATOR_RISE_EM: std::ops::RangeInclusive<f32> = 0.17..=0.8;
/// Denominator baseline below the bar, in ems.
const DENOMINATOR_DROP_EM: std::ops::RangeInclusive<f32> = 0.5..=1.3;
/// Largest offset of the two numbers' centres from each other, in ems.
const CENTRE_TOLERANCE_EM: f32 = 0.2;
/// Largest difference between each end of the bar and that end of the wider number, in ems. A
/// table rule runs past the numbers it separates, so it is no fraction bar.
const BAR_END_TOLERANCE_EM: f32 = 0.3;
/// Largest gap between a sign and the bar it precedes, in ems.
const SIGN_GAP_EM: f32 = 0.4;
/// Height of the bar above the baseline of its row, in ems of the numbers, for a fraction with no
/// sign to take the baseline from.
const AXIS_EM: f32 = 0.35;
/// Largest size of a fraction's numbers against the text around them. A fraction in a table is set
/// in script size (about 0.7), while the figures above and below a sum rule match the text.
const MAX_NUMBER_TO_TEXT_SIZE: f32 = 0.8;
/// Distance from the middle of a pair within which a baseline counts as text around it, in ems of
/// the numbers.
const TEXT_REACH_EM: f32 = 3.0;
/// Largest difference between the line step above a pair and the pair's own step, as a share of the
/// latter, for the pair to be the last two lines of a column of figures.
const LINE_STEP_TOLERANCE: f32 = 0.15;

/// A thin horizontal line or bar, in page space.
#[derive(Debug, Clone, Copy)]
pub(in crate::pdf::native) struct FractionBar {
    left: f32,
    right: f32,
    y: f32,
}

pub(in crate::pdf::native) fn fraction_bars(paths: &[PathContent]) -> Vec<FractionBar> {
    paths
        .iter()
        .filter(|path| {
            path.bbox.width > 0.0
                && path.bbox.height.abs() <= MAX_BAR_THICKNESS_PTS
                && ((path.is_straight_line() && path.has_stroke()) || crate::pdf::rules::painted_rule_bar(path))
        })
        .map(|path| FractionBar {
            left: path.bbox.x,
            right: path.bbox.x + path.bbox.width,
            y: path.bbox.y + path.bbox.height * 0.5,
        })
        .collect()
}

#[derive(Clone, Copy)]
struct Number {
    index: usize,
    left: f32,
    right: f32,
    baseline: f32,
    size: f32,
}

fn is_level_text(span: &TextSpan) -> bool {
    span.rotation_degrees == 0.0
        && span.wmode == 0
        && span.artifact_type.is_none()
        && span.font_size.is_finite()
        && span.font_size > 0.0
}

fn extent(span: &TextSpan) -> (f32, f32) {
    span.ink_x_range()
        .unwrap_or((span.bbox.x, span.bbox.x + span.bbox.width))
}

fn number(index: usize, span: &TextSpan, baselines: &RawBaselines) -> Option<Number> {
    let text = span.text.trim();
    let is_number = text.starts_with(|c: char| c.is_ascii_digit())
        && text.ends_with(|c: char| c.is_ascii_digit())
        && text.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ','));
    let (left, right) = extent(span);
    let baseline = baselines.of(span);
    (is_number && is_level_text(span) && baseline.is_finite()).then_some(Number {
        index,
        left,
        right,
        baseline,
        size: span.font_size,
    })
}

/// Pairs of numbers, upper first, centred on each other one fraction's height apart.
fn stacked_pairs(mut numbers: Vec<Number>) -> Vec<(Number, Number)> {
    numbers.sort_by(|a, b| b.baseline.total_cmp(&a.baseline));
    let nearest = NUMERATOR_RISE_EM.start() + DENOMINATOR_DROP_EM.start();
    let farthest = NUMERATOR_RISE_EM.end() + DENOMINATOR_DROP_EM.end();
    let mut pairs = Vec::new();
    for (position, upper) in numbers.iter().enumerate() {
        for lower in &numbers[position + 1..] {
            let drop = upper.baseline - lower.baseline;
            if drop > farthest * upper.size {
                break;
            }
            let offset = (upper.left + upper.right - lower.left - lower.right).abs() * 0.5;
            if drop >= nearest * upper.size && offset <= CENTRE_TOLERANCE_EM * upper.size {
                pairs.push((*upper, *lower));
            }
        }
    }
    pairs
}

/// Whether the column of `pair` goes on above it in the same line step. Such a pair is an amount and the
/// total under its rule, not a fraction.
fn ends_a_column(pair: &(Number, Number), numbers: &[Number]) -> bool {
    let (upper, lower) = pair;
    let step = upper.baseline - lower.baseline;
    numbers.iter().any(|above| {
        above.left < upper.right
            && above.right > upper.left
            && (above.baseline - upper.baseline - step).abs() <= LINE_STEP_TOLERANCE * step
    })
}

/// Keep the pairs set clearly smaller than the median size of the text around them. The numbers of
/// all pairs are left out of that text, and a pair with no text around it is dropped.
fn retain_small_pairs(pairs: &mut Vec<(Number, Number)>, spans: &[TextSpan], baselines: &RawBaselines) {
    let mut stacked = vec![false; spans.len()];
    for (upper, lower) in pairs.iter() {
        stacked[upper.index] = true;
        stacked[lower.index] = true;
    }
    let mut text: Vec<(f32, f32)> = spans
        .iter()
        .zip(stacked)
        .filter(|(span, stacked)| !stacked && is_level_text(span) && !span.text.trim().is_empty())
        .map(|(span, _)| (baselines.of(span), span.font_size))
        .filter(|(baseline, _)| baseline.is_finite())
        .collect();
    text.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut sizes = Vec::new();
    pairs.retain(|(upper, lower)| {
        let size = upper.size.max(lower.size);
        let middle = (upper.baseline + lower.baseline) * 0.5;
        let reach = TEXT_REACH_EM * size;
        let start = text.partition_point(|&(baseline, _)| baseline < middle - reach);
        sizes.clear();
        sizes.extend(
            text[start..]
                .iter()
                .take_while(|&&(baseline, _)| baseline <= middle + reach)
                .map(|&(_, size)| size),
        );
        sizes.sort_by(f32::total_cmp);
        // The lower median: a tie between two sizes keeps the pair apart. ~keep
        sizes
            .get(sizes.len().saturating_sub(1) / 2)
            .is_some_and(|&reference| size <= MAX_NUMBER_TO_TEXT_SIZE * reference)
    });
}

fn divides(bar: &FractionBar, upper: &Number, lower: &Number) -> bool {
    let size = upper.size.max(lower.size);
    let reach = BAR_END_TOLERANCE_EM * size;
    NUMERATOR_RISE_EM.contains(&((upper.baseline - bar.y) / size))
        && DENOMINATOR_DROP_EM.contains(&((bar.y - lower.baseline) / size))
        && (bar.left - upper.left.min(lower.left)).abs() <= reach
        && (bar.right - upper.right.max(lower.right)).abs() <= reach
}

/// Whether `span` is a sign set on the row's baseline directly before `bar`.
fn signs(span: &TextSpan, baselines: &RawBaselines, bar: &FractionBar) -> bool {
    let size = span.font_size;
    let gap = bar.left - extent(span).1;
    matches!(span.text.trim(), "\u{2212}" | "-" | "+")
        && is_level_text(span)
        && (-0.1 * size..=SIGN_GAP_EM * size).contains(&gap)
        && (0.0..=0.45 * size).contains(&(bar.y - baselines.of(span)))
}

/// Replace each drawn fraction of `spans`, with the sign before it, by one `a/b` span on the
/// baseline of its row. Only numbers smaller than the text around them are a fraction, and `bars` is
/// called only when some of those are stacked.
pub(in crate::pdf::native) fn join_drawn_fractions(
    spans: &mut Vec<TextSpan>,
    baselines: &RawBaselines,
    bars: impl FnOnce() -> Vec<FractionBar>,
) {
    let numbers: Vec<Number> = spans
        .iter()
        .enumerate()
        .filter_map(|(index, span)| number(index, span, baselines))
        .collect();
    let mut pairs = stacked_pairs(numbers.clone());
    pairs.retain(|pair| !ends_a_column(pair, &numbers));
    retain_small_pairs(&mut pairs, spans, baselines);
    if pairs.is_empty() {
        return;
    }
    let mut bars = bars();
    bars.sort_by(|a, b| a.y.total_cmp(&b.y));

    let mut joined: Vec<Option<TextSpan>> = vec![None; spans.len()];
    let mut used = vec![false; spans.len()];
    for (upper, lower) in pairs {
        if used[upper.index] || used[lower.index] {
            continue;
        }
        let size = upper.size.max(lower.size);
        let lowest = upper.baseline - NUMERATOR_RISE_EM.end() * size;
        let start = bars.partition_point(|bar| bar.y < lowest);
        let Some(bar) = bars[start..]
            .iter()
            .take_while(|bar| bar.y <= upper.baseline)
            .find(|bar| divides(bar, &upper, &lower))
        else {
            continue;
        };
        let sign = (0..spans.len()).find(|&index| !used[index] && signs(&spans[index], baselines, bar));

        let mut span = spans[sign.unwrap_or(upper.index)].clone();
        let left = match sign {
            Some(_) => span.bbox.x,
            None => upper.left.min(lower.left).min(bar.left),
        };
        let right = upper.right.max(lower.right).max(bar.right);
        span.bbox.y = match sign {
            Some(_) => baselines.of(&span),
            None => bar.y - AXIS_EM * span.font_size,
        };
        span.bbox.x = left;
        span.bbox.width = right - left;
        span.text = format!(
            "{}{}/{}",
            sign.map_or("", |index| spans[index].text.trim()),
            spans[upper.index].text.trim(),
            spans[lower.index].text.trim()
        );
        span.text_rise = 0.0;
        span.char_widths.clear();
        span.char_x_offsets.clear();
        span.inferred_space_offsets.clear();
        span.set_ink_x_range(None);
        span.style = None;

        let members = [Some(upper.index), Some(lower.index), sign];
        let mut anchor = upper.index;
        for index in members.into_iter().flatten() {
            used[index] = true;
            anchor = anchor.min(index);
        }
        joined[anchor] = Some(span);
    }

    *spans = std::mem::take(spans)
        .into_iter()
        .zip(joined)
        .zip(used)
        .filter_map(|((span, joined), used)| joined.or((!used).then_some(span)))
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use xberg_native_pdf::geometry::Rect;

    fn span(text: &str, size: f32, x: f32, width: f32, baseline: f32) -> TextSpan {
        TextSpan {
            text: text.to_string(),
            bbox: Rect::new(x, baseline, width, size),
            font_size: size,
            ..TextSpan::default()
        }
    }

    fn bar(left: f32, width: f32, y: f32) -> FractionBar {
        FractionBar {
            left,
            right: left + width,
            y,
        }
    }

    fn join(mut spans: Vec<TextSpan>, bars: Vec<FractionBar>) -> Vec<(String, f32)> {
        join_drawn_fractions(&mut spans, &RawBaselines::default(), || bars);
        spans.into_iter().map(|span| (span.text, span.bbox.y)).collect()
    }

    fn texts(spans: Vec<(String, f32)>) -> Vec<String> {
        spans.into_iter().map(|(text, _)| text).collect()
    }

    #[test]
    fn should_join_a_signed_fraction_on_the_baseline_of_its_sign() {
        let spans = vec![
            span("TDCCCS-E4", 9.96, 72.8, 57.0, 200.0),
            span("\u{2212}", 9.96, 238.73, 7.75, 200.0),
            span("5", 6.97, 247.67, 3.97, 203.9),
            span("8", 6.97, 247.67, 3.97, 196.55),
        ];

        let joined = join(spans, vec![bar(247.67, 3.97, 202.47)]);

        assert_eq!(
            joined,
            [("TDCCCS-E4".to_string(), 200.0), ("\u{2212}5/8".to_string(), 200.0)]
        );
    }

    #[test]
    fn should_join_fractions_whose_numbers_differ_in_width() {
        let spans = vec![
            span("TDCCCS-E4", 9.96, 72.8, 57.0, 200.0),
            span("1299", 6.97, 172.82, 15.9, 203.9),
            span("640", 6.97, 174.8, 11.93, 196.55),
        ];

        let joined = join(spans, vec![bar(172.82, 15.885, 202.47)]);

        assert_eq!(texts(joined), ["TDCCCS-E4", "1299/640"]);
    }

    #[test]
    fn should_keep_stacked_numbers_that_no_bar_divides() {
        let spans = vec![
            span("TDCCCS-E4", 9.96, 72.8, 57.0, 200.0),
            span("13", 6.97, 176.79, 7.95, 203.9),
            span("8", 6.97, 178.78, 3.97, 196.55),
        ];

        assert_eq!(texts(join(spans, Vec::new())), ["TDCCCS-E4", "13", "8"]);
    }

    #[test]
    fn should_keep_numbers_of_two_rows_that_a_table_rule_separates() {
        let spans = vec![
            span("Total", 14.0, 20.0, 30.0, 200.0),
            span("12", 10.0, 100.0, 10.0, 205.0),
            span("34", 10.0, 100.0, 10.0, 193.0),
        ];

        assert_eq!(texts(join(spans, vec![bar(72.0, 470.0, 202.0)])), ["Total", "12", "34"]);
    }

    #[test]
    fn should_keep_an_underlined_number_above_another_number() {
        let spans = vec![
            span("Total", 14.0, 20.0, 30.0, 200.0),
            span("12", 10.0, 100.0, 10.0, 205.0),
            span("34", 10.0, 100.0, 10.0, 193.0),
        ];

        assert_eq!(texts(join(spans, vec![bar(100.0, 10.0, 203.6)])), ["Total", "12", "34"]);
    }

    #[test]
    fn should_keep_two_rows_that_a_sum_rule_as_wide_as_the_figures_separates() {
        let spans = vec![
            span("Annual report", 16.0, 72.0, 100.0, 215.0),
            span("Revenue", 10.0, 72.0, 40.0, 200.0),
            span("1,234", 10.0, 300.0, 25.0, 200.0),
            span("Other income", 10.0, 72.0, 60.0, 188.0),
            span("5,678", 10.0, 300.0, 25.0, 188.0),
        ];

        let joined = join(spans, vec![bar(300.0, 25.0, 197.0)]);

        assert_eq!(
            texts(joined),
            ["Annual report", "Revenue", "1,234", "Other income", "5,678"]
        );
    }

    #[test]
    fn should_keep_an_amount_above_the_rule_of_a_total_in_small_print() {
        let spans = vec![
            span("Heat", 11.0, 80.0, 22.0, 219.0),
            span("125", 7.0, 300.0, 11.7, 219.0),
            span("Water", 11.0, 80.0, 28.0, 209.5),
            span("85", 7.0, 300.0, 11.7, 209.5),
            span("Total", 11.0, 80.0, 26.0, 200.0),
            span("550", 7.0, 300.0, 11.7, 200.0),
        ];

        let joined = join(spans, vec![bar(300.0, 11.7, 207.7)]);

        assert_eq!(texts(joined), ["Heat", "125", "Water", "85", "Total", "550"]);
    }

    #[test]
    fn should_keep_stacked_numbers_with_no_text_to_compare_their_size_with() {
        let spans = vec![
            span("1,234", 10.0, 300.0, 25.0, 200.0),
            span("5,678", 10.0, 300.0, 25.0, 188.0),
        ];

        let joined = join(spans, vec![bar(300.0, 25.0, 197.0)]);

        assert_eq!(texts(joined), ["1,234", "5,678"]);
    }
}
