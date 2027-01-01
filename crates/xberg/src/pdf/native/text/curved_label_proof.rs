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
    trace_shadow_chains(route, spans);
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

// This oracle is local to the reporter's synthetic fixture and never feeds extraction. ~keep
const LABELS: [&str; 12] = [
    "Riverside Avenue",
    "Meadow Street",
    "Harbor Road",
    "Chestnut Lane",
    "Orchard Drive",
    "Mill Bridge",
    "Station Plaza",
    "Willow Court",
    "Garden Terrace",
    "Market Square",
    "Riverside Avenue",
    "Meadow Street",
];

#[allow(clippy::print_stderr)]
fn trace_shadow_chains(route: &str, spans: &[TextSpan]) {
    if spans.len() > MAX_PAIR_SPANS {
        return;
    }
    let chains = shadow_chains(spans);
    let turning = chains.samples.iter().filter(|sample| sample.turning).count();
    let longest = chains
        .samples
        .iter()
        .map(|sample| sample.spans.len())
        .max()
        .unwrap_or(0);
    let spaces = chains
        .samples
        .iter()
        .filter(|sample| sample.turning)
        .map(|sample| {
            sample
                .spans
                .iter()
                .filter(|&&i| spans[i].text.trim().is_empty())
                .count()
        })
        .sum::<usize>();
    let (words, labels) = score_shadow_labels(&chains, spans);
    eprintln!(
        "proof6145_shadow route={route} spans={} chains={} turning={turning} longest={longest} spaces={spaces} forks_in={} forks_out={} unresolved={} recovered_words={words} uncovered_words={} recovered_labels={labels} uncovered_labels={}",
        spans.len(),
        chains.samples.len(),
        chains.forks_in,
        chains.forks_out,
        chains.unresolved,
        LABELS.len() * 2 - words,
        LABELS.len() - labels,
    );
    let (grounded_words, exact_labels, unmatched_turning) = score_exact_chains(&chains, spans);
    let source_letters = spans
        .iter()
        .flat_map(|span| span.text.chars())
        .filter(char::is_ascii_alphabetic)
        .count();
    let single_letter_spans = spans
        .iter()
        .filter(|span| matches!(span.text.as_bytes(), [letter] if letter.is_ascii_alphabetic()))
        .count();
    let expected_letters = LABELS
        .iter()
        .flat_map(|label| label.chars())
        .filter(char::is_ascii_alphabetic)
        .count();
    let qualified = if spans.len() == 13 {
        turning == 0
    } else {
        grounded_words == 24 && exact_labels == 12 && unmatched_turning == 0 && chains.unresolved == 0
    };
    eprintln!(
        "proof6145_exact_shadow route={route} spans={} source_letters={source_letters} single_letter_spans={single_letter_spans} expected_letters={expected_letters} grounded_words={grounded_words} exact_labels={exact_labels} unmatched_turning={unmatched_turning} turning={turning} unresolved={} qualified={qualified}",
        spans.len(),
        chains.unresolved,
    );
}

#[derive(Default)]
struct ShadowChains {
    samples: Vec<ShadowChain>,
    forks_in: usize,
    forks_out: usize,
    unresolved: usize,
}

#[derive(Default)]
struct ShadowChain {
    spans: Vec<usize>,
    turning: bool,
}

fn same_shadow_scope(a: &TextSpan, b: &TextSpan) -> bool {
    a.mcid_scope == b.mcid_scope
        && a.mcid == b.mcid
        && a.page_rotation_applied == 0
        && b.page_rotation_applied == 0
        && !a.mirrored
        && !b.mirrored
        && a.font_size == b.font_size
        && a.text.chars().count() == 1
        && b.text.chars().count() == 1
}

fn shadow_chains(spans: &[TextSpan]) -> ShadowChains {
    let mut next = vec![None; spans.len()];
    let mut outgoing = vec![0; spans.len()];
    let mut incoming = vec![0; spans.len()];
    for (from, a) in spans.iter().enumerate() {
        for (to, b) in spans.iter().enumerate() {
            if from == to || !same_shadow_scope(a, b) {
                continue;
            }
            if let Some(turn) = placement(a, b) {
                outgoing[from] += 1;
                incoming[to] += 1;
                next[from] = Some((to, turn));
            }
        }
    }

    let mut accepted_in = vec![false; spans.len()];
    for (edge, degree) in next.iter_mut().zip(&outgoing) {
        if let Some((to, _)) = *edge {
            if *degree == 1 && incoming[to] == 1 {
                accepted_in[to] = true;
            } else {
                *edge = None;
            }
        }
    }
    let mut result = ShadowChains {
        forks_in: incoming.iter().filter(|&&degree| degree > 1).count(),
        forks_out: outgoing.iter().filter(|&&degree| degree > 1).count(),
        ..ShadowChains::default()
    };
    let mut seen = vec![false; spans.len()];
    for (start, &has_predecessor) in accepted_in.iter().enumerate() {
        if has_predecessor {
            continue;
        }
        let mut sample = ShadowChain::default();
        let mut cursor = start;
        while !seen[cursor] {
            seen[cursor] = true;
            sample.spans.push(cursor);
            let Some((to, turn)) = next[cursor] else { break };
            sample.turning |= turn.abs() > 0.01;
            cursor = to;
        }
        result.samples.push(sample);
    }
    // A directed cycle has no unambiguous chain origin. No span is removed from the real read. ~keep
    result.unresolved = seen.iter().filter(|&&found| !found).count();
    result
}

fn score_shadow_labels(chains: &ShadowChains, spans: &[TextSpan]) -> (usize, usize) {
    use std::collections::BTreeMap;

    let mut want_words = BTreeMap::new();
    let mut want_labels = BTreeMap::new();
    for label in LABELS {
        *want_labels.entry(label.to_string()).or_insert(0usize) += 1;
        for word in label.split_whitespace() {
            *want_words.entry(word.to_string()).or_insert(0usize) += 1;
        }
    }
    let take = |pool: &mut BTreeMap<String, usize>, key: &str| {
        let Some(count) = pool.get_mut(key).filter(|count| **count > 0) else {
            return 0;
        };
        *count -= 1;
        1
    };
    let (mut words, mut labels) = (0, 0);
    for chain in chains.samples.iter().filter(|sample| sample.turning) {
        let text = chain.spans.iter().map(|&i| spans[i].text.as_str()).collect::<String>();
        let tokens: Vec<_> = text.split_whitespace().collect();
        labels += take(&mut want_labels, &tokens.join(" "));
        for word in tokens {
            words += take(&mut want_words, word);
        }
    }
    (words, labels)
}

/// Count only complete chains that contain a literal source word-space, in order.
fn score_exact_chains(chains: &ShadowChains, spans: &[TextSpan]) -> (usize, usize, usize) {
    let mut matched = [false; LABELS.len()];
    let (mut words, mut labels, mut unmatched_turning) = (0, 0, 0);
    for chain in chains.samples.iter().filter(|sample| sample.turning) {
        let text = chain
            .spans
            .iter()
            .map(|&index| spans[index].text.as_str())
            .collect::<String>();
        if let Some(position) = LABELS
            .iter()
            .enumerate()
            .position(|(index, label)| !matched[index] && text == *label)
        {
            matched[position] = true;
            labels += 1;
            words += LABELS[position].split_ascii_whitespace().count();
        } else {
            unmatched_turning += 1;
        }
    }
    (words, labels, unmatched_turning)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arranged_spans(labels: &[&str], initial_angle: f32, turn: f32, gap_after_first: f32) -> Vec<TextSpan> {
        let mut spans = Vec::new();
        for (index, label) in labels.iter().enumerate() {
            let (mut x, mut y, mut angle) = (0.0, index as f32 * 250.0, initial_angle);
            for (position, character) in label.chars().enumerate() {
                let mut span = TextSpan {
                    text: character.to_string(),
                    font_size: 10.0,
                    rotation_degrees: angle,
                    ..TextSpan::default()
                };
                span.bbox.x = x;
                span.bbox.y = y;
                spans.push(span);
                let (sin, cos) = angle.to_radians().sin_cos();
                let advance = if position == 0 { gap_after_first } else { 7.2 };
                x += cos * advance;
                y += sin * advance;
                angle += turn;
            }
        }
        spans
    }

    #[test]
    fn exact_shadow_requires_complete_positioned_label_chains() {
        let curved = arranged_spans(&LABELS, 20.0, -4.0, 7.2);
        let shadow = shadow_chains(&curved);
        assert_eq!(score_exact_chains(&shadow, &curved), (24, 12, 0));
        assert_eq!(shadow.unresolved, 0);
        let partial = arranged_spans(&["Riverside", "Avenue"], 20.0, -4.0, 7.2);
        assert_eq!(score_exact_chains(&shadow_chains(&partial), &partial), (0, 0, 2));
        for (angle, turn, gap) in [(0.0, 0.0, 7.2), (90.0, 0.0, 7.2), (20.0, -4.0, 72.0)] {
            let control = arranged_spans(&["AB"], angle, turn, gap);
            let shadow = shadow_chains(&control);
            assert!(shadow.samples.iter().all(|chain| !chain.turning));
            assert_eq!(score_exact_chains(&shadow, &control), (0, 0, 0));
        }
    }

    #[test]
    fn curved_placement_evidence_distinguishes_variable_turn_from_sideways_and_gutter() {
        assert_eq!(tangent_turn((7.2, 0.0), (0.0, 4.0), 10.0), Some(4.0));
        assert_eq!(tangent_turn((7.2, 0.0), (0.0, 0.0), 10.0), Some(0.0));
        assert_eq!(tangent_turn((0.0, 7.2), (90.0, 90.0), 10.0), Some(0.0));
        assert_eq!(tangent_turn((72.0, 0.0), (0.0, 4.0), 10.0), None);
        assert_eq!(tangent_turn((7.2, 8.0), (0.0, 4.0), 10.0), None);
    }
}
