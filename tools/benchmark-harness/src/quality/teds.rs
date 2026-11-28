//! Tree-Edit-Distance-based Similarity (TEDS) for tables, and its structure-only variant TEDS-S.
//!
//! Reference: Zhong, ShafieiBavani and Jimeno Yepes, "Image-based table recognition: data, model,
//! and evaluation" (PubTabNet, ECCV 2020), as implemented by OmniDocBench's evaluator at
//! github.com/opendatalab/OmniDocBench commit baf13e5a009cb3bc7400ab7891b6a05d7fd330b7:
//! `src/metrics/table_metric.py` (TEDS) and `src/core/preprocess/data_preprocess.py`
//! (`normalized_html_table`, `normalize_table_cell_text`).
//!
//! A table is the tree `table -> tr* -> td*`. After upstream's normalization `th` is a `td` and
//! `thead`/`tbody` are unwrapped, so header cells and sections carry no weight. Insert and delete
//! cost 1; renaming costs 1 when the tags or the `colspan`/`rowspan` differ, otherwise, for two
//! cells, the character Levenshtein distance between their normalized texts divided by the longer
//! text (0 for TEDS-S, which compares no text). `TEDS = 1 - distance / n`, `n` being the larger
//! count of nodes below the `table` root.
//!
//! Upstream solves the distance with APTED; this module uses Zhang-Shasha, which computes the same
//! (optimal) tree edit distance. Two deliberate simplifications: inline markup inside a cell is
//! flattened to its text (upstream strips `span`/`sup`/`sub`/`div`/`p` but keeps e.g. `<b>` as a
//! node and a token), and a table pair whose node product exceeds [`MAX_NODE_PAIRS`] scores 0,
//! the score upstream gives a pair whose evaluation times out.

use std::collections::BTreeMap;

use unicode_normalization::UnicodeNormalization;

use super::structural_sidecar::TableNode;

/// Largest `pred_nodes * gt_nodes` product evaluated; two `f64` matrices of this size are held.
const MAX_NODE_PAIRS: usize = 9_000_000;

/// LaTeX commands upstream rewrites inside table cells, applied in this order (`TABLE_LATEX_TEXT_REPLACEMENTS`).
const LATEX_TEXT_REPLACEMENTS: [(&str, &str); 31] = [
    (r"\checkmark", "√"),
    (r"\checked", "√"),
    (r"\surd", "√"),
    (r"\times", "×"),
    (r"\xmark", "×"),
    (r"\crossmark", "×"),
    (r"\pm", "±"),
    (r"\mp", "∓"),
    (r"\alpha", "α"),
    (r"\beta", "β"),
    (r"\gamma", "γ"),
    (r"\gama", "γ"),
    (r"\mu", "μ"),
    (r"\lambda", "λ"),
    (r"\theta", "θ"),
    (r"\eta", "η"),
    (r"\pi", "π"),
    (r"\rho", "ρ"),
    (r"\sigma", "σ"),
    (r"\omega", "ω"),
    (r"\delta", "δ"),
    (r"\Delta", "Δ"),
    (r"\epsilon", "ε"),
    (r"\varepsilon", "ε"),
    (r"\phi", "φ"),
    (r"\varphi", "φ"),
    (r"\tau", "τ"),
    (r"\partial", "∂"),
    (r"\varnothing", "∅"),
    (r"\emptyset", "∅"),
    (r"\sim", "～"),
];

/// Symbols upstream folds to one glyph (`TABLE_DIRECT_TEXT_REPLACEMENTS`).
const DIRECT_TEXT_REPLACEMENTS: [(&str, &str); 16] = [
    ("✓", "√"),
    ("✔", "√"),
    ("☑", "√"),
    ("✅", "√"),
    ("🗸", "√"),
    ("✗", "×"),
    ("✘", "×"),
    ("✕", "×"),
    ("✖", "×"),
    ("☒", "×"),
    ("❌", "×"),
    ("╳", "×"),
    ("⨯", "×"),
    ("Ø", "∅"),
    ("∼", "～"),
    ("〜", "～"),
];

/// Escaped characters upstream unescapes after the symbol replacements.
const ESCAPE_REPLACEMENTS: [(&str, &str); 4] = [(r"\%", "%"), (r"\#", "#"), (r"\&", "&"), (r"\_", "_")];

/// A cell holding only one of these is a dash placeholder (`TABLE_STANDALONE_TEXT_REPLACEMENTS`).
const STANDALONE_DASHES: [&str; 5] = ["-", "–", "−", "－", "—"];

/// Math delimiters stripped from a whole cell (`TABLE_MATH_WRAPPERS`), longest first.
const MATH_WRAPPERS: [(&str, &str); 4] = [("$$", "$$"), (r"\[", r"\]"), (r"\(", r"\)"), ("$", "$")];

/// Longest inner text upstream unwraps from math delimiters.
const MAX_UNWRAPPED_MATH_CHARS: usize = 128;

/// TEDS and TEDS-S of a fixture's tables.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableScores {
    pub teds: f64,
    pub teds_structure: f64,
}

/// Normalize one cell's text the way upstream's `normalize_table_cell_text` does.
pub fn normalize_cell_text(text: &str) -> String {
    let text: String = text.nfkc().collect();
    let text = text.replace('\u{a0}', " ").replace('\u{200b}', "");
    let text = apply_symbol_replacements(&text);
    let text = strip_math_wrappers(&text);
    let text = apply_symbol_replacements(&text);
    let text = if STANDALONE_DASHES.contains(&text.trim()) {
        "—".to_string()
    } else {
        text
    };
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn apply_symbol_replacements(text: &str) -> String {
    let mut text = text.to_string();
    for (from, to) in LATEX_TEXT_REPLACEMENTS
        .iter()
        .chain(DIRECT_TEXT_REPLACEMENTS.iter())
        .chain(ESCAPE_REPLACEMENTS.iter())
    {
        if text.contains(from) {
            text = text.replace(from, to);
        }
    }
    text
}

fn strip_math_wrappers(text: &str) -> String {
    let mut text = text.trim().to_string();
    'unwrap: loop {
        for (left, right) in MATH_WRAPPERS {
            if text.len() < left.len() + right.len() || !text.starts_with(left) || !text.ends_with(right) {
                continue;
            }
            let inner = text[left.len()..text.len() - right.len()].trim();
            let unwrappable = !inner.is_empty()
                && inner.chars().count() <= MAX_UNWRAPPED_MATH_CHARS
                && !inner.contains(['<', '>', '$']);
            if unwrappable {
                text = inner.to_string();
                continue 'unwrap;
            }
        }
        return text;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeKind {
    Table,
    Row,
    Cell,
}

#[derive(Debug, Clone)]
struct FlatNode {
    kind: NodeKind,
    colspan: usize,
    rowspan: usize,
    content: Vec<char>,
}

/// A table tree in post-order with each node's leftmost leaf and the Zhang-Shasha keyroots.
#[derive(Debug, Clone)]
struct FlatTree {
    nodes: Vec<FlatNode>,
    leftmost: Vec<usize>,
    keyroots: Vec<usize>,
    cell_count: usize,
}

impl FlatTree {
    fn from_table(table: &TableNode, structure_only: bool) -> Self {
        let mut rows: BTreeMap<usize, Vec<_>> = BTreeMap::new();
        for cell in &table.cells {
            rows.entry(cell.row).or_default().push(cell);
        }
        let n_rows = table.n_rows.max(rows.keys().next_back().map_or(0, |row| row + 1));

        let mut nodes = Vec::new();
        let mut leftmost = Vec::new();
        for row in 0..n_rows {
            let first = nodes.len();
            let mut cells = rows.remove(&row).unwrap_or_default();
            cells.sort_by_key(|cell| cell.col);
            for cell in cells {
                let content = if structure_only {
                    Vec::new()
                } else {
                    normalize_cell_text(&cell.text).chars().collect()
                };
                leftmost.push(nodes.len());
                nodes.push(FlatNode {
                    kind: NodeKind::Cell,
                    colspan: cell.colspan.max(1),
                    rowspan: cell.rowspan.max(1),
                    content,
                });
            }
            leftmost.push(first);
            nodes.push(FlatNode {
                kind: NodeKind::Row,
                colspan: 1,
                rowspan: 1,
                content: Vec::new(),
            });
        }
        leftmost.push(0);
        nodes.push(FlatNode {
            kind: NodeKind::Table,
            colspan: 1,
            rowspan: 1,
            content: Vec::new(),
        });

        let mut seen = vec![false; nodes.len()];
        let mut keyroots: Vec<usize> = (0..nodes.len())
            .rev()
            .filter(|&index| !std::mem::replace(&mut seen[leftmost[index]], true))
            .collect();
        keyroots.reverse();
        let cell_count = nodes.iter().filter(|node| node.kind == NodeKind::Cell).count();
        Self {
            nodes,
            leftmost,
            keyroots,
            cell_count,
        }
    }

    /// Nodes below the `table` root: upstream's `len(table.xpath(".//*"))`.
    fn descendant_count(&self) -> usize {
        self.nodes.len() - 1
    }
}

fn rename_cost(a: &FlatNode, b: &FlatNode) -> f64 {
    if a.kind != b.kind || a.colspan != b.colspan || a.rowspan != b.rowspan {
        return 1.0;
    }
    if a.kind != NodeKind::Cell || (a.content.is_empty() && b.content.is_empty()) {
        return 0.0;
    }
    super::edit_distance(&a.content, &b.content) as f64 / a.content.len().max(b.content.len()) as f64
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

fn teds_of_trees(pred: &FlatTree, gt: &FlatTree) -> f64 {
    if pred.cell_count == 0 || gt.cell_count == 0 {
        return 0.0;
    }
    if pred.nodes.len().saturating_mul(gt.nodes.len()) > MAX_NODE_PAIRS {
        tracing::warn!(
            pred_nodes = pred.nodes.len(),
            gt_nodes = gt.nodes.len(),
            "table pair too large for TEDS; scored 0 as upstream scores a timed-out pair"
        );
        return 0.0;
    }
    let n_nodes = pred.descendant_count().max(gt.descendant_count()) as f64;
    (1.0 - tree_edit_distance(pred, gt) / n_nodes).clamp(0.0, 1.0)
}

/// TEDS (or TEDS-S with `structure_only`) of one predicted table against one ground-truth table.
/// A table without cells scores 0, as upstream scores an empty prediction.
pub fn teds(pred: &TableNode, gt: &TableNode, structure_only: bool) -> f64 {
    teds_of_trees(
        &FlatTree::from_table(pred, structure_only),
        &FlatTree::from_table(gt, structure_only),
    )
}

/// Score a fixture's predicted tables against its ground-truth tables.
///
/// Tables are paired one to one, greedily by highest TEDS (ties by ground-truth then predicted
/// index); TEDS-S is read on the same pairs. Each score is the sum over pairs divided by the larger
/// of the two table counts, so an unmatched table on either side counts as 0. Ground-truth tables
/// without cells are ignored; `None` when none remain, as there is no table to score.
pub fn score_tables(pred: &[TableNode], gt: &[TableNode]) -> Option<TableScores> {
    let gt: Vec<&TableNode> = gt.iter().filter(|table| !table.cells.is_empty()).collect();
    if gt.is_empty() {
        return None;
    }
    let pred: Vec<&TableNode> = pred.iter().filter(|table| !table.cells.is_empty()).collect();
    let denominator = gt.len().max(pred.len()) as f64;

    let gt_trees: Vec<FlatTree> = gt.iter().map(|table| FlatTree::from_table(table, false)).collect();
    let pred_trees: Vec<FlatTree> = pred.iter().map(|table| FlatTree::from_table(table, false)).collect();
    let mut candidates: Vec<(f64, usize, usize)> = Vec::with_capacity(gt.len() * pred.len());
    for (gt_index, gt_tree) in gt_trees.iter().enumerate() {
        for (pred_index, pred_tree) in pred_trees.iter().enumerate() {
            candidates.push((teds_of_trees(pred_tree, gt_tree), gt_index, pred_index));
        }
    }
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));

    let mut gt_used = vec![false; gt.len()];
    let mut pred_used = vec![false; pred.len()];
    let (mut teds_sum, mut structure_sum) = (0.0, 0.0);
    for (score, gt_index, pred_index) in candidates {
        if gt_used[gt_index] || pred_used[pred_index] {
            continue;
        }
        gt_used[gt_index] = true;
        pred_used[pred_index] = true;
        teds_sum += score;
        structure_sum += teds(pred[pred_index], gt[gt_index], true);
    }
    Some(TableScores {
        teds: teds_sum / denominator,
        teds_structure: structure_sum / denominator,
    })
}

#[cfg(test)]
#[path = "teds/tests.rs"]
mod tests;
