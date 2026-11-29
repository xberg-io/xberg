//! Ground-truth sidecars beside a fixture's ground truth that feed the table, formula and furniture
//! scores.
//!
//! `scripts/build_structural_sidecar.py` and `scripts/import_omnidocbench.py` write them next to
//! `<id>.md` under the same stem: `<id>.html` (the source HTML of every table, as the evaluation
//! scores it), `<id>.structural.json` (typed structure; tables keep real spans when the source HTML
//! was available, but no inline markup), `<id>.formulas.json` (display formulas as LaTeX) and
//! `<id>.ignorable.json` (blocks the evaluation neither rewards nor penalises).

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::structural_sidecar::TableNode;

/// The scoring sidecars found for one fixture; a field is `None` when its sidecar is absent.
#[derive(Debug, Clone, Default)]
pub struct ScoringSidecars {
    /// Ground-truth table HTML, one entry per table: from the `.html` sidecar, else rendered from the
    /// `.structural.json` tables.
    pub tables: Option<Vec<String>>,
    /// Ground-truth display formulas (LaTeX).
    pub formulas: Option<Vec<String>>,
    /// Texts of the `.ignorable.json` blocks.
    pub ignorable: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct StructuralTables {
    nodes: Vec<serde_json::Value>,
}

/// The table nodes of a `.structural.json` sidecar. Read loosely so that a node kind this crate does
/// not model cannot hide the tables.
pub fn tables_from_structural_json(json: &str) -> Result<Vec<TableNode>, serde_json::Error> {
    let sidecar: StructuralTables = serde_json::from_str(json)?;
    sidecar
        .nodes
        .into_iter()
        .filter(|node| node.get("kind").and_then(serde_json::Value::as_str) == Some("table"))
        .map(serde_json::from_value)
        .collect()
}

fn read_if_present(path: &Path) -> Result<Option<String>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    std::fs::read_to_string(path)
        .map(Some)
        .map_err(|error| format!("failed to read {}: {error}", path.display()))
}

impl ScoringSidecars {
    /// Load the sidecars that share `ground_truth`'s stem; `formulas_json` (the fixture's
    /// `ground_truth.formulas_json`, resolved) overrides the `<stem>.formulas.json` sibling. A
    /// sidecar that exists but cannot be read or parsed is an error, never a silently missing score.
    pub fn load_beside(ground_truth: &Path, formulas_json: Option<&Path>) -> Result<Self, String> {
        let sibling = |extension: &str| ground_truth.with_extension(extension);

        let tables = match read_if_present(&sibling("html"))? {
            Some(html) => Some(super::html_tables::split_html_tables(&html)),
            None => read_if_present(&sibling("structural.json"))?
                .map(|json| {
                    tables_from_structural_json(&json).map_err(|error| {
                        format!(
                            "invalid structural sidecar {}: {error}",
                            sibling("structural.json").display()
                        )
                    })
                })
                .transpose()?
                .map(|tables| tables.iter().map(super::html_tables::table_node_html).collect()),
        };

        let formulas_path: PathBuf = formulas_json.map_or_else(|| sibling("formulas.json"), Path::to_path_buf);
        let formulas = read_if_present(&formulas_path)?
            .map(|json| {
                super::formula::parse_formulas_sidecar(&json)
                    .map_err(|error| format!("invalid formulas sidecar {}: {error}", formulas_path.display()))
            })
            .transpose()?;

        let ignorable = read_if_present(&sibling("ignorable.json"))?
            .map(|json| {
                super::ignorable::parse_ignorable_sidecar(&json).map_err(|error| {
                    format!(
                        "invalid ignorable sidecar {}: {error}",
                        sibling("ignorable.json").display()
                    )
                })
            })
            .transpose()?;
        Ok(Self {
            tables,
            formulas,
            ignorable,
        })
    }
}
