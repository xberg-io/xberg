use std::cell::LazyCell;
use std::collections::BTreeMap;

use roxmltree::Node;

use super::{CHART_NAMESPACE, DRAWINGML_NAMESPACE, MARKUP_COMPATIBILITY_NAMESPACE};

/// Empty entries one chart may gain for its blank points, so that a made-up point number or point
/// count cannot inflate the text.
pub(in crate::extraction::pptx) const MAX_BLANK_POINTS: usize = 1_000;

/// Stands in the text where a gap first does not fit: no later entry of the chart has a known
/// position.
pub(super) const UNPOSITIONED: &str = "(remaining entries unpositioned)";

/// Data labels taken from cells are cached in this namespace, with points of the chart namespace.
const CHART_2012_NAMESPACE: &str = "http://schemas.microsoft.com/office/drawing/2012/chart";

/// What an `mc:Choice` in a chart may require: the namespaces of charts and of their text, and the
/// extensions `c14`, `c15` and `c16`, which keep points and values in the chart namespace.
const SUPPORTED_CHART_NAMESPACES: [&str; 5] = [
    CHART_NAMESPACE,
    DRAWINGML_NAMESPACE,
    "http://schemas.microsoft.com/office/drawing/2007/8/2/chart",
    CHART_2012_NAMESPACE,
    "http://schemas.microsoft.com/office/drawing/2014/chart",
];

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
/// unnumbered point is read in file order without empty entries. A numeric value cache with no
/// point records yields no entries.
pub(super) fn cache_entries(
    cache: Node<'_, '_>,
    blank_budget: &mut usize,
    unpositioned: &mut Option<usize>,
) -> Vec<String> {
    let is_numeric = LazyCell::new(|| is_numeric_value(cache));
    let children = chosen_children(cache);
    let points: Vec<(Option<usize>, Option<String>)> = children
        .iter()
        .filter(|node| is_chart_element(node, "pt"))
        .map(|&point| {
            let mut values = chosen_children(point)
                .into_iter()
                .filter(|node| is_chart_element(node, "v"));
            let text = values.find_map(|value| value_text(value, || *is_numeric));
            (number_attribute(point, "idx"), text)
        })
        .collect();
    // A numeric value range with a count but no cached points contributes no data.
    // Keep category slots and blanks in caches that actually contain points.
    if points.is_empty() && *is_numeric {
        return Vec::new();
    }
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
    let count = children
        .iter()
        .find(|node| is_chart_element(node, "ptCount"))
        .and_then(|&node| number_attribute(node, "val"));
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
    plain_attribute(node, name)?.trim().parse().ok()
}

/// The attribute `name` without a namespace. `Node::attribute` also takes `x:name`.
fn plain_attribute<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    let mut attributes = node.attributes();
    attributes
        .find(|attribute| attribute.namespace().is_none() && attribute.name() == name)
        .map(|attribute| attribute.value())
}

fn is_chart_element(node: &Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().namespace() == Some(CHART_NAMESPACE) && node.tag_name().name() == name
}

/// `node` and the elements below it in document order, without those of branches that are not chosen.
pub(super) fn chosen_descendants<'a, 'input: 'a>(node: Node<'a, 'input>) -> impl Iterator<Item = Node<'a, 'input>> {
    let mut open = vec![node];
    std::iter::from_fn(move || {
        let node = open.pop()?;
        open.extend(chosen_children(node).into_iter().rev());
        Some(node)
    })
}

/// The child elements of `node`, with those of the chosen branch in place of an `mc:AlternateContent`:
/// the first `mc:Choice` that requires only what [`is_supported_choice`] knows, else the `mc:Fallback`. A
/// chosen branch counts as it is, so an empty value in it stays blank. An `mc:AlternateContent` directly in
/// a chosen branch is replaced the same way; no element is looked at twice.
fn chosen_children<'a, 'input>(node: Node<'a, 'input>) -> Vec<Node<'a, 'input>> {
    let mut children = Vec::new();
    let mut open: Vec<_> = node.children().rev().filter(Node::is_element).collect();
    while let Some(child) = open.pop() {
        if !child.has_tag_name((MARKUP_COMPATIBILITY_NAMESPACE, "AlternateContent")) {
            children.push(child);
            continue;
        }
        let choice = child.children().find(is_supported_choice);
        let fallback = || {
            child
                .children()
                .find(|node| node.has_tag_name((MARKUP_COMPATIBILITY_NAMESPACE, "Fallback")))
        };
        if let Some(chosen) = choice.or_else(fallback) {
            open.extend(chosen.children().rev().filter(Node::is_element));
        }
    }
    children
}

/// Whether `node` is an `mc:Choice` whose `Requires` lists prefixes, all of supported namespaces.
fn is_supported_choice(node: &Node<'_, '_>) -> bool {
    let is_supported = |prefix| {
        node.lookup_namespace_uri(Some(prefix))
            .is_some_and(|namespace| SUPPORTED_CHART_NAMESPACES.contains(&namespace))
    };
    node.has_tag_name((MARKUP_COMPATIBILITY_NAMESPACE, "Choice"))
        && plain_attribute(*node, "Requires").is_some_and(|prefixes| {
            !prefixes.trim_ascii().is_empty() && prefixes.split_ascii_whitespace().all(is_supported)
        })
}

pub(super) fn value_text(node: Node<'_, '_>, is_numeric: impl FnOnce() -> bool) -> Option<String> {
    let text = node.text()?.trim();
    if text.is_empty() {
        return None;
    }
    if !is_numeric() {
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
