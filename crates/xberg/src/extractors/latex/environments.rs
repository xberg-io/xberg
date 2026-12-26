//! LaTeX environment names.

/// Whether an environment name holds display math.
///
/// The LaTeX extractor and the Org extractor both meet these environments, so
/// the list lives in one place.
pub(crate) fn is_math_environment(name: &str) -> bool {
    matches!(
        name,
        "equation"
            | "equation*"
            | "align"
            | "align*"
            | "gather"
            | "gather*"
            | "multline"
            | "multline*"
            | "eqnarray"
            | "eqnarray*"
            | "math"
            | "displaymath"
            | "flalign"
            | "flalign*"
            | "cases"
    )
}
