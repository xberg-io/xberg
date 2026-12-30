use std::collections::BTreeMap;

use roxmltree::Node;

use super::{CHART_NAMESPACE, MARKUP_COMPATIBILITY_NAMESPACE};

/// Empty entries one chart may gain for its blank points, so that a made-up point number or point
/// count cannot inflate the text.
pub(in crate::extraction::pptx) const MAX_BLANK_POINTS: usize = 1_000;

/// Stands in the text where a gap first does not fit: no later entry of the chart has a known
/// position.
pub(super) const UNPOSITIONED: &str = "(remaining entries unpositioned)";

/// Data labels taken from cells are cached in this namespace, with points of the chart namespace.
const CHART_2012_NAMESPACE: &str = "http://schemas.microsoft.com/office/drawing/2012/chart";

pub(super) fn is_cache(node: Node<'_, '_>) -> bool {
    let name = node.tag_name();
    match name.namespace() {
        Some(CHART_NAMESPACE) => matches!(name.name(), "strCache" | "numCache" | "strLit" | "numLit"),
        Some(CHART_2012_NAMESPACE) => name.name() == "dlblRangeCache",
        _ => false,
    }
}

/// Texts of one cached series in point number order, with an empty entry for each blank point up to
/// the point count or the last point, so that every value keeps its position. A series with an
/// unnumbered point is read in file order without empty entries.
pub(super) fn cache_entries(
    cache: Node<'_, '_>,
    blank_budget: &mut usize,
    unpositioned: &mut Option<usize>,
) -> Vec<String> {
    let is_numeric = is_numeric_value(cache);
    let points: Vec<(Option<usize>, Option<String>)> = chosen_children(cache)
        .into_iter()
        .filter(|node| is_chart_element(node, "pt"))
        .map(|point| {
            let mut values = chosen_children(point)
                .into_iter()
                .filter(|node| is_chart_element(node, "v"));
            let text = values.find_map(|value| value_text(value, is_numeric));
            (number_attribute(point, "idx"), text)
        })
        .collect();
    if points.iter().any(|(index, _)| index.is_none()) {
        return points.into_iter().filter_map(|(_, text)| text).collect();
    }
    // ~keep Office requires point numbers to be unique (MS-OI29500 2.1.1528), so no rule picks among
    // repeated ones. The last one with text wins: a later entry replaces an earlier one, and a blank
    // repeat takes no text away.
    let mut numbered: BTreeMap<usize, Option<String>> = BTreeMap::new();
    for (index, text) in points.into_iter().filter_map(|(index, text)| Some((index?, text))) {
        let slot = numbered.entry(index).or_default();
        if text.is_some() {
            *slot = text;
        }
    }

    let last_slot = numbered.keys().next_back().map_or(0, |index| index.saturating_add(1));
    let mut entries = Vec::new();
    for (index, text) in numbered {
        if let Some(text) = text {
            add_blanks(&mut entries, index, blank_budget, unpositioned);
            entries.push(text);
        }
    }
    let count = cache
        .children()
        .find(|node| is_chart_element(node, "ptCount"))
        .and_then(|node| number_attribute(node, "val"));
    let slots = count.unwrap_or(0).max(last_slot);
    add_blanks(&mut entries, slots, blank_budget, unpositioned);
    entries
}

/// Adds empty entries up to `length`. A gap over what is left of the budget ends the padding of the
/// chart, and the index of the first entry after it is kept once.
fn add_blanks(entries: &mut Vec<String>, length: usize, blank_budget: &mut usize, unpositioned: &mut Option<usize>) {
    let blanks = length.saturating_sub(entries.len());
    if blanks <= *blank_budget {
        *blank_budget -= blanks;
        entries.resize(entries.len() + blanks, String::new());
    } else if unpositioned.is_none() {
        *unpositioned = Some(entries.len());
        *blank_budget = 0;
    }
}

fn number_attribute(node: Node<'_, '_>, name: &str) -> Option<usize> {
    node.attribute(name)?.trim().parse().ok()
}

fn is_chart_element(node: &Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().namespace() == Some(CHART_NAMESPACE) && node.tag_name().name() == name
}

/// The child elements of `node`, with those of the chosen branch in place of an `mc:AlternateContent`:
/// its `mc:Choice`, or its `mc:Fallback` when the choice is empty.
fn chosen_children<'a, 'input>(node: Node<'a, 'input>) -> Vec<Node<'a, 'input>> {
    let mut children = Vec::new();
    for child in node.children().filter(Node::is_element) {
        if !child.has_tag_name((MARKUP_COMPATIBILITY_NAMESPACE, "AlternateContent")) {
            children.push(child);
            continue;
        }
        let branch = |name| {
            child
                .children()
                .find(|node| node.has_tag_name((MARKUP_COMPATIBILITY_NAMESPACE, name)))
                .filter(Node::has_children)
        };
        if let Some(chosen) = branch("Choice").or_else(|| branch("Fallback")) {
            children.extend(chosen.children().filter(Node::is_element));
        }
    }
    children
}

pub(super) fn value_text(node: Node<'_, '_>, is_numeric: bool) -> Option<String> {
    let text = node.text()?.trim();
    if text.is_empty() {
        return None;
    }
    if !is_numeric {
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

pub(super) fn is_numeric_value(node: Node<'_, '_>) -> bool {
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
