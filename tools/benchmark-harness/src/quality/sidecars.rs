//! Ground-truth sidecars beside a fixture's ground truth that feed the table and furniture scores.
//!
//! `scripts/build_structural_sidecar.py` and `scripts/import_omnidocbench.py` write them next to
//! `<id>.md` under the same stem: `<id>.structural.json` (typed structure; tables keep real spans
//! when the source HTML was available), `<id>.html` (the source HTML of every table) and
//! `<id>.ignorable.json` (blocks the evaluation neither rewards nor penalises).

use std::path::Path;

use serde::Deserialize;

use super::structural_sidecar::TableNode;

/// The scoring sidecars found for one fixture; a field is `None` when its sidecar is absent.
#[derive(Debug, Clone, Default)]
pub struct ScoringSidecars {
    /// Ground-truth tables from `.structural.json`, else from the `.html` sidecar.
    pub tables: Option<Vec<TableNode>>,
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

impl ScoringSidecars {
    /// Load the sidecars that share `ground_truth`'s stem. A sidecar that exists but cannot be read
    /// or parsed is an error, never a silently missing score.
    pub fn load_beside(ground_truth: &Path) -> Result<Self, String> {
        let read = |extension: &str| -> Result<Option<(std::path::PathBuf, String)>, String> {
            let path = ground_truth.with_extension(extension);
            if !path.is_file() {
                return Ok(None);
            }
            std::fs::read_to_string(&path)
                .map(|contents| Some((path.clone(), contents)))
                .map_err(|error| format!("failed to read {}: {error}", path.display()))
        };

        let tables = match read("structural.json")? {
            Some((path, json)) => Some(
                tables_from_structural_json(&json)
                    .map_err(|error| format!("invalid structural sidecar {}: {error}", path.display()))?,
            ),
            None => read("html")?.map(|(_, html)| super::html_tables::parse_html_tables(&html)),
        };
        let ignorable = read("ignorable.json")?
            .map(|(path, json)| {
                super::ignorable::parse_ignorable_sidecar(&json)
                    .map_err(|error| format!("invalid ignorable sidecar {}: {error}", path.display()))
            })
            .transpose()?;
        Ok(Self { tables, ignorable })
    }
}
