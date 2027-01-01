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
    let mut gaps = [0; 4];
    let mut tangent_without_sequence = 0;
    let mut turning_without_sequence = 0;
    let mut space_without_sequence = 0;
    let mut current_run = 1;
    let mut longest_run = usize::from(!spans.is_empty());
    let mut separated_runs = 0;
    for pair in by_source.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        unique_seams += usize::from(a.sequence != b.sequence);
        let successor = a.sequence.checked_add(1) == Some(b.sequence);
        source_successors += usize::from(successor);
        let gap = b.sequence - a.sequence;
        gaps[match gap {
            0 => 0,
            1 => 1,
            2..=4 => 2,
            _ => 3,
        }] += 1;
        let positioned = placement(a, b);
        let turn = positioned.unwrap_or_default();
        tangent_without_sequence += usize::from(positioned.is_some());
        turning_without_sequence += usize::from(positioned.is_some() && turn.abs() > 0.01);
        space_without_sequence += usize::from(positioned.is_some() && space_seam(a, b));
        let tangent = successor && positioned.is_some();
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
    let (geo_edges, unique_edges, reversed, curved_unique, space_unique) = geometric_links(spans);
    eprintln!(
        "proof6145_geometry route={route} spans={} gap_equal={} gap_one={} gap_small={} gap_large={} adjacent_tangent={tangent_without_sequence} adjacent_turning={turning_without_sequence} adjacent_space={space_without_sequence} geometric_edges={geo_edges} unique_edges={unique_edges} reversed_edges={reversed} turning_unique={curved_unique} space_unique={space_unique} pair_scan={}",
        spans.len(),
        gaps[0],
        gaps[1],
        gaps[2],
        gaps[3],
        spans.len() <= MAX_PAIR_SPANS,
    );
}

const MAX_PAIR_SPANS: usize = 256;

fn space_seam(a: &TextSpan, b: &TextSpan) -> bool {
    a.text.trim().is_empty() || b.text.trim().is_empty()
}

/// Same placement window as the prior receipt, independent of extraction sequence.
fn placement(a: &TextSpan, b: &TextSpan) -> Option<f32> {
    if a.font_name != b.font_name || a.wmode != 0 || b.wmode != 0 || !a.font_size.is_finite() || a.font_size <= 0.0 {
        return None;
    }
    tangent_turn(
        (b.bbox.x - a.bbox.x, b.bbox.y - a.bbox.y),
        (a.rotation_degrees, b.rotation_degrees),
        a.font_size,
    )
}

fn tangent_turn((dx, dy): (f32, f32), (a, b): (f32, f32), em: f32) -> Option<f32> {
    let (sin, cos) = a.to_radians().sin_cos();
    let advance = dx * cos + dy * sin;
    let across = dy * cos - dx * sin;
    let turn = (b - a + 180.0).rem_euclid(360.0) - 180.0;
    ((0.35..=1.05).contains(&(advance / em)) && across.abs() <= 0.12 * em && turn.abs() <= 8.0).then_some(turn)
}

/// Count only mutually unambiguous in-scope pairs, independently of vector/source order.
fn geometric_links(spans: &[TextSpan]) -> (usize, usize, usize, usize, usize) {
    if spans.len() > MAX_PAIR_SPANS {
        return (0, 0, 0, 0, 0);
    }
    let mut links = vec![None; spans.len()];
    let mut incoming = vec![0; spans.len()];
    let mut edges = 0;
    for (from, a) in spans.iter().enumerate() {
        for (to, b) in spans.iter().enumerate() {
            if from == to
                || a.mcid_scope != b.mcid_scope
                || a.mcid != b.mcid
                || a.text.chars().count() != 1
                || b.text.chars().count() != 1
            {
                continue;
            }
            if let Some(turn) = placement(a, b) {
                edges += 1;
                incoming[to] += 1;
                links[from] = match links[from] {
                    None => Some((to, turn, true)),
                    Some((previous, turn, _)) => Some((previous, turn, false)),
                };
            }
        }
    }
    let (mut unique, mut reversed, mut turning, mut spaces) = (0, 0, 0, 0);
    for (from, link) in links.into_iter().enumerate() {
        let Some((to, turn, true)) = link else { continue };
        if incoming[to] == 1 {
            unique += 1;
            reversed += usize::from(spans[to].sequence < spans[from].sequence);
            turning += usize::from(turn.abs() > 0.01);
            spaces += usize::from(space_seam(&spans[from], &spans[to]));
        }
    }
    (edges, unique, reversed, turning, spaces)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curved_placement_evidence_distinguishes_variable_turn_from_sideways_and_gutter() {
        assert_eq!(tangent_turn((7.2, 0.0), (0.0, 4.0), 10.0), Some(4.0));
        assert_eq!(tangent_turn((7.2, 0.0), (0.0, 0.0), 10.0), Some(0.0));
        assert_eq!(tangent_turn((0.0, 7.2), (90.0, 90.0), 10.0), Some(0.0));
        assert_eq!(tangent_turn((72.0, 0.0), (0.0, 4.0), 10.0), None);
        assert_eq!(tangent_turn((7.2, 8.0), (0.0, 4.0), 10.0), None);
    }
}
