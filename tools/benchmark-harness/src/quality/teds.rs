//! Tree-Edit-Distance-based Similarity (TEDS) for tables, and its structure-only variant TEDS-S, as
//! OmniDocBench's end-to-end evaluation computes them.
//!
//! Reference: Zhong, ShafieiBavani and Jimeno Yepes, "Image-based table recognition: data, model,
//! and evaluation" (PubTabNet, ECCV 2020), as implemented by OmniDocBench at
//! github.com/opendatalab/OmniDocBench commit baf13e5a009cb3bc7400ab7891b6a05d7fd330b7:
//! `src/metrics/table_metric.py` (`TEDS`), `src/core/matching/match.py` (`match_gt2pred_simple`)
//! and `src/dataset/end2end_dataset.py` (table matching and normalization).
//!
//! Both tables are first normalized with [`normalized_html_table`]. The tree is every element below
//! the `table`, except that a `td` is a leaf whose content is the token sequence of its inside:
//! each character of text, and `<tag>`/`</tag>` for every element inside the cell, so inline markup
//! such as `<b>` or `<br>` counts. Insert and delete cost 1; renaming costs 1 when the tags or the
//! `colspan`/`rowspan` differ, otherwise, for two cells with any content, the token Levenshtein
//! distance divided by the longer sequence (TEDS-S keeps no content). `TEDS = 1 - distance / n`,
//! `n` being the larger count of elements below either `table`, inline elements included.
//!
//! Upstream solves the distance with APTED; this module uses Zhang-Shasha, which computes the same
//! optimal tree edit distance. A pair whose node product exceeds [`MAX_NODE_PAIRS`] scores 0, the
//! score upstream gives a pair whose evaluation times out.

use super::html_tree::{self, Element, Node};
use super::table_normalize::{body_table, normalized_html_table};

/// Largest `pred_nodes * gt_nodes` product evaluated; two `f64` matrices of this size are held.
const MAX_NODE_PAIRS: usize = 9_000_000;

/// Table scores of one fixture: the mean over its ground-truth tables.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableScores {
    pub teds: f64,
    pub teds_structure: f64,
    /// Ground-truth tables the means are taken over.
    pub table_count: usize,
}

#[derive(Debug, Clone)]
struct FlatNode {
    tag: String,
    /// `(colspan, rowspan)` of a `td`; `None` for every other element.
    spans: Option<(i64, i64)>,
    content: Vec<String>,
}

/// A tree in post-order with each node's leftmost leaf and the Zhang-Shasha keyroots.
#[derive(Debug, Clone)]
struct FlatTree {
    nodes: Vec<FlatNode>,
    leftmost: Vec<usize>,
    keyroots: Vec<usize>,
}

/// The token sequence of a cell's inside (upstream's `tokenize` without the cell's own tags).
fn cell_tokens(children: &[Node], tokens: &mut Vec<String>) {
    for child in children {
        match child {
            Node::Text(text) => tokens.extend(text.chars().map(String::from)),
            Node::Element(element) => {
                tokens.push(format!("<{}>", element.tag));
                cell_tokens(&element.children, tokens);
                if element.tag != "unk" {
                    tokens.push(format!("</{}>", element.tag));
                }
            }
        }
    }
}

/// Python's `int()` on a span attribute; `None` where upstream raises and scores the pair 0.
fn span_value(element: &Element, name: &str) -> Option<i64> {
    element.attr(name).map_or(Some(1), |value| value.trim().parse().ok())
}

impl FlatTree {
    /// `None` when a span attribute is not an integer.
    fn from_table(table: &Element, structure_only: bool) -> Option<Self> {
        let mut tree = Self {
            nodes: Vec::new(),
            leftmost: Vec::new(),
            keyroots: Vec::new(),
        };
        tree.push(table, structure_only)?;
        let mut seen = vec![false; tree.nodes.len()];
        let leftmost = &tree.leftmost;
        let mut keyroots: Vec<usize> = (0..leftmost.len())
            .rev()
            .filter(|&index| !std::mem::replace(&mut seen[leftmost[index]], true))
            .collect();
        keyroots.reverse();
        tree.keyroots = keyroots;
        Some(tree)
    }

    /// Append `element`'s subtree in post-order; returns its leftmost leaf.
    fn push(&mut self, element: &Element, structure_only: bool) -> Option<usize> {
        let first = self.nodes.len();
        let (spans, content) = if element.tag == "td" {
            let spans = (span_value(element, "colspan")?, span_value(element, "rowspan")?);
            let mut content = Vec::new();
            if !structure_only {
                cell_tokens(&element.children, &mut content);
            }
            (Some(spans), content)
        } else {
            for child in element.elements() {
                self.push(child, structure_only)?;
            }
            (None, Vec::new())
        };
        self.leftmost.push(first);
        self.nodes.push(FlatNode {
            tag: element.tag.clone(),
            spans,
            content,
        });
        Some(first)
    }
}

/// Levenshtein distance between two sequences.
fn sequence_distance<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    let (a, b) = if a.len() < b.len() { (b, a) } else { (a, b) };
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for (i, item_a) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, item_b) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(item_a != item_b);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

fn rename_cost(a: &FlatNode, b: &FlatNode) -> f64 {
    if a.tag != b.tag || a.spans != b.spans {
        return 1.0;
    }
    if a.tag != "td" || (a.content.is_empty() && b.content.is_empty()) {
        return 0.0;
    }
    sequence_distance(&a.content, &b.content) as f64 / a.content.len().max(b.content.len()) as f64
}

/// Zhang-Shasha tree edit distance with unit insert/delete and [`rename_cost`].
fn tree_edit_distance(a: &FlatTree, b: &FlatTree) -> f64 {
    let (n, m) = (a.nodes.len(), b.nodes.len());
    let mut tree_distance = vec![0.0; n * m];
    let mut forest = vec![0.0; (n + 1) * (m + 1)];
    for &i in &a.keyroots {
        for &j in &b.keyroots {
            forest_distance(a, b, (i, j), &mut forest, &mut tree_distance);
        }
    }
    tree_distance[n * m - 1]
}

/// Fill `tree_distance` for every node pair whose leftmost leaves are those of keyroots `(i, j)`,
/// using `forest` (row stride `b.nodes.len() + 1`) as the forest-distance scratch matrix.
fn forest_distance(a: &FlatTree, b: &FlatTree, (i, j): (usize, usize), forest: &mut [f64], tree_distance: &mut [f64]) {
    let m = b.nodes.len();
    let stride = m + 1;
    let (left_i, left_j) = (a.leftmost[i], b.leftmost[j]);
    let (rows, cols) = (i - left_i + 2, j - left_j + 2);
    forest[0] = 0.0;
    for x in 1..rows {
        forest[x * stride] = forest[(x - 1) * stride] + 1.0;
    }
    for y in 1..cols {
        forest[y] = forest[y - 1] + 1.0;
    }
    for x in 1..rows {
        let node_a = left_i + x - 1;
        for y in 1..cols {
            let node_b = left_j + y - 1;
            let delete = forest[(x - 1) * stride + y] + 1.0;
            let insert = forest[x * stride + y - 1] + 1.0;
            let pair = node_a * m + node_b;
            forest[x * stride + y] = if a.leftmost[node_a] == left_i && b.leftmost[node_b] == left_j {
                let rename = forest[(x - 1) * stride + y - 1] + rename_cost(&a.nodes[node_a], &b.nodes[node_b]);
                tree_distance[pair] = delete.min(insert).min(rename);
                tree_distance[pair]
            } else {
                let (p, q) = (a.leftmost[node_a] - left_i, b.leftmost[node_b] - left_j);
                delete.min(insert).min(forest[p * stride + q] + tree_distance[pair])
            };
        }
    }
}

/// Upstream's `TEDS.evaluate` on two normalized documents (see [`normalized_html_table`]).
pub fn teds_of_normalized(pred: &str, gt: &str, structure_only: bool) -> f64 {
    if pred.is_empty() || gt.is_empty() {
        return 0.0;
    }
    let (pred_document, gt_document) = (html_tree::parse(pred), html_tree::parse(gt));
    let (Some(pred_table), Some(gt_table)) = (body_table(&pred_document), body_table(&gt_document)) else {
        return 0.0;
    };
    let n_nodes = pred_table.descendant_count().max(gt_table.descendant_count());
    let (Some(pred_tree), Some(gt_tree)) = (
        FlatTree::from_table(pred_table, structure_only),
        FlatTree::from_table(gt_table, structure_only),
    ) else {
        return 0.0;
    };
    // Upstream divides by zero here and scores the failed pair 0. ~keep
    if n_nodes == 0 {
        return 0.0;
    }
    if pred_tree.nodes.len().saturating_mul(gt_tree.nodes.len()) > MAX_NODE_PAIRS {
        tracing::warn!(
            pred_nodes = pred_tree.nodes.len(),
            gt_nodes = gt_tree.nodes.len(),
            "table pair too large for TEDS; scored 0 as upstream scores a timed-out pair"
        );
        return 0.0;
    }
    1.0 - tree_edit_distance(&pred_tree, &gt_tree) / n_nodes as f64
}

/// TEDS (or TEDS-S with `structure_only`) of one predicted table's HTML against one ground-truth
/// table's HTML, both normalized first.
pub fn teds(pred_html: &str, gt_html: &str, structure_only: bool) -> f64 {
    teds_of_normalized(
        &normalized_html_table(pred_html),
        &normalized_html_table(gt_html),
        structure_only,
    )
}

/// Normalized edit distance of two strings in characters, 0 when both are empty
/// (upstream's `compute_edit_distance_matrix_new`).
pub(crate) fn normalized_edit_distance(a: &str, b: &str) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let longest = a.len().max(b.len());
    if longest == 0 {
        return 0.0;
    }
    sequence_distance(&a, &b) as f64 / longest as f64
}

/// Score a fixture's predicted tables against its ground-truth tables, as upstream's end-to-end
/// evaluation does: both sides are normalized, tables with an empty normalization are dropped, the
/// ground truth is matched to the predictions by a minimum-cost assignment on normalized edit
/// distance (`match_gt2pred_simple`), predicted tables left unmatched are dropped, and a
/// ground-truth table left unmatched scores 0. Each score is the mean over the ground-truth tables;
/// `None` when the ground truth has no table.
pub fn score_tables(pred_html: &[String], gt_html: &[String]) -> Option<TableScores> {
    let gt: Vec<String> = gt_html
        .iter()
        .map(|html| normalized_html_table(html))
        .filter(|normalized| !normalized.is_empty())
        .collect();
    if gt.is_empty() {
        return None;
    }
    let pred: Vec<String> = pred_html
        .iter()
        .map(|html| normalized_html_table(html))
        .filter(|normalized| !normalized.is_empty())
        .collect();
    let costs: Vec<Vec<f64>> = gt
        .iter()
        .map(|gt_table| {
            pred.iter()
                .map(|pred_table| normalized_edit_distance(gt_table, pred_table))
                .collect()
        })
        .collect();
    let (mut teds_sum, mut structure_sum) = (0.0, 0.0);
    for (gt_index, pred_index) in super::assignment::linear_sum_assignment(&costs) {
        teds_sum += teds_of_normalized(&pred[pred_index], &gt[gt_index], false);
        structure_sum += teds_of_normalized(&pred[pred_index], &gt[gt_index], true);
    }
    let count = gt.len() as f64;
    Some(TableScores {
        teds: teds_sum / count,
        teds_structure: structure_sum / count,
        table_count: gt.len(),
    })
}

#[cfg(test)]
#[path = "teds/tests.rs"]
mod tests;
