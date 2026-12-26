//! Operator request limits shared by the JSON request and MCP surfaces.

/// The input limit of one extraction request or MCP batch when the operator sets none.
pub(crate) const DEFAULT_MAX_INPUTS: usize = 64;

/// Validation message used by both the HTTP body extractor and MCP `extract_batch`.
#[cfg(any(feature = "api", feature = "mcp"))]
pub(crate) fn too_many_inputs_message(count: usize, limit: usize) -> String {
    format!("Too many inputs: {count} exceeds the limit of {limit} per request")
}
