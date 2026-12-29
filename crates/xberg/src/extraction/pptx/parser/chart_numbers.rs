use roxmltree::Node;

use super::CHART_NAMESPACE;

/// Empty entries one chart may gain for its blank points, so that a made-up point number or point
/// count cannot inflate the text. A gap that does not fit is left out.
pub(super) const MAX_BLANK_POINTS: usize = 1_000;

pub(super) fn is_cache(node: Node<'_, '_>) -> bool {
    node.is_element()
        && node.tag_name().namespace() == Some(CHART_NAMESPACE)
        && matches!(node.tag_name().name(), "strCache" | "numCache" | "strLit" | "numLit")
}

/// Texts of one cached series in point number order, with an empty entry for each blank point up to
/// the point count, so that every value keeps its position. A series with no text gains nothing, and
/// one with an unnumbered point is read in file order without empty entries.
pub(super) fn cache_entries(cache: Node<'_, '_>, blank_budget: &mut usize) -> Vec<String> {
    let mut points: Vec<(Option<usize>, String)> = cache
        .children()
        .filter(|node| is_chart_element(node, "pt"))
        .filter_map(|point| {
            let value = point.children().find(|node| is_chart_element(node, "v"))?;
            Some((number_attribute(point, "idx"), value_text(value)?))
        })
        .collect();
    if points.is_empty() || points.iter().any(|(index, _)| index.is_none()) {
        return points.into_iter().map(|(_, text)| text).collect();
    }
    points.sort_by_key(|(index, _)| *index);

    let mut entries = Vec::new();
    for (index, text) in points {
        add_blanks(&mut entries, index, blank_budget);
        entries.push(text);
    }
    let count = cache
        .children()
        .find(|node| is_chart_element(node, "ptCount"))
        .and_then(|node| number_attribute(node, "val"));
    add_blanks(&mut entries, count, blank_budget);
    entries
}

/// Adds empty entries up to `length`, if they fit in what is left of the budget.
fn add_blanks(entries: &mut Vec<String>, length: Option<usize>, blank_budget: &mut usize) {
    let blanks = length.unwrap_or(0).saturating_sub(entries.len());
    if blanks <= *blank_budget {
        *blank_budget -= blanks;
        entries.resize(entries.len() + blanks, String::new());
    }
}

fn number_attribute(node: Node<'_, '_>, name: &str) -> Option<usize> {
    node.attribute(name)?.trim().parse().ok()
}

fn is_chart_element(node: &Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().namespace() == Some(CHART_NAMESPACE) && node.tag_name().name() == name
}

pub(super) fn value_text(node: Node<'_, '_>) -> Option<String> {
    let text = node.text()?.trim();
    if text.is_empty() {
        return None;
    }
    if !is_numeric_value(node) {
        return Some(text.to_string());
    }
    let Some(value) = text.parse::<f64>().ok().filter(|value| value.is_finite()) else {
        return Some(text.to_string());
    };
    // ~keep Office displays 15 significant digits, while numeric caches retain binary noise past them (#2298).
    let rounded = format!("{value:.14e}")
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite());
    Some(rounded.map_or_else(|| text.to_string(), |value| value.to_string()))
}

fn is_numeric_value(node: Node<'_, '_>) -> bool {
    let mut numeric = false;
    for ancestor in node.ancestors() {
        if ancestor.tag_name().namespace() != Some(CHART_NAMESPACE) {
            continue;
        }
        match ancestor.tag_name().name() {
            "cat" | "tx" => return false,
            "numCache" | "numLit" => numeric = true,
            _ => {}
        }
    }
    numeric
}
