use super::{TextSpan, is_mostly_turned, is_unrotated};

/// Inspect source neighbours without changing rotation, geometry, or the document's order.
#[allow(clippy::print_stderr)]
pub(super) fn trace(route: &str, spans: &[TextSpan], fragmented: bool) {
    if spans.len() > 1024 {
        eprintln!("proof6145 route={route} frame=over_span_limit spans={}", spans.len());
        return;
    }
    let single = spans.iter().filter(|span| span.text.chars().count() == 1).count();
    let turned = spans.iter().filter(|span| !is_unrotated(span)).count();
    let mut by_source: Vec<_> = spans.iter().collect();
    by_source.sort_unstable_by_key(|span| span.sequence);

    let mut unique_seams = 0;
    let mut source_successors = 0;
    let mut nearby_tangent_seams = 0;
    let mut variable_angle_seams = 0;
    let mut nearby_space_seams = 0;
    let mut current_run = 1;
    let mut longest_run = usize::from(!spans.is_empty());
    let mut separated_runs = 0;
    for pair in by_source.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        unique_seams += usize::from(a.sequence != b.sequence);
        let successor = a.sequence.checked_add(1) == Some(b.sequence);
        source_successors += usize::from(successor);
        let (sin, cos) = a.rotation_degrees.to_radians().sin_cos();
        let dx = b.bbox.x - a.bbox.x;
        let dy = b.bbox.y - a.bbox.y;
        let advance = dx * cos + dy * sin;
        let across = dy * cos - dx * sin;
        let turn = (b.rotation_degrees - a.rotation_degrees + 180.0).rem_euclid(360.0) - 180.0;
        // The synthetic author spaces origins by 0.72 em and turns each glyph by four degrees.
        // Use a wider diagnostic window to allow angle snapping and reported origin differences.
        let tangent = successor
            && a.font_name == b.font_name
            && a.wmode == 0
            && b.wmode == 0
            && a.font_size.is_finite()
            && a.font_size > 0.0
            && (0.35..=1.05).contains(&(advance / a.font_size))
            && across.abs() <= 0.12 * a.font_size
            && turn.abs() <= 8.0;
        if tangent {
            nearby_tangent_seams += 1;
            variable_angle_seams += usize::from(turn.abs() > 0.01);
            nearby_space_seams += usize::from(a.text.trim().is_empty() || b.text.trim().is_empty());
            current_run += 1;
            longest_run = longest_run.max(current_run);
        } else {
            separated_runs += usize::from(current_run >= 4);
            current_run = 1;
        }
    }
    separated_runs += usize::from(current_run >= 4);
    eprintln!(
        "proof6145 route={route} spans={} single={single} turned={turned} mostly_turned={} fragmented={fragmented}          unique_seams={unique_seams} source_successors={source_successors} nearby_tangent_seams={nearby_tangent_seams}          variable_angle_seams={variable_angle_seams} nearby_space_seams={nearby_space_seams} longest_run={longest_run}          separated_runs={separated_runs}",
        spans.len(),
        is_mostly_turned(spans),
    );
}
