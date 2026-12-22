//! Operator request limits shared by the JSON request and MCP surfaces.

/// Most inputs one extraction request or MCP batch may carry.
pub(crate) const MAX_INPUTS_ENV: &str = "XBERG_MAX_INPUTS_PER_REQUEST";

/// Read `XBERG_MAX_INPUTS_PER_REQUEST`: unset, unparsable or `0` leaves inputs unlimited.
#[cfg(feature = "mcp")]
pub(crate) fn max_inputs_from_env() -> Option<usize> {
    max_inputs_from_lookup(|name| std::env::var(name).ok())
}

pub(crate) fn max_inputs_from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Option<usize> {
    match lookup(MAX_INPUTS_ENV) {
        Some(value) => match value.trim().parse::<usize>() {
            Ok(limit) => (limit > 0).then_some(limit),
            Err(_) => {
                tracing::warn!("{MAX_INPUTS_ENV}={value:?} is not a valid usize; inputs stay unlimited");
                None
            }
        },
        None => None,
    }
}

/// Validation message used by both the HTTP body extractor and MCP `extract_batch`.
pub(crate) fn too_many_inputs_message(count: usize, limit: usize) -> String {
    format!("Too many inputs: {count} exceeds the limit of {limit} per request")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_inputs_parses_positive_values_and_zero_removes_the_limit() {
        assert_eq!(max_inputs_from_lookup(|_| None), None);
        assert_eq!(max_inputs_from_lookup(|_| Some("16".into())), Some(16));
        assert_eq!(max_inputs_from_lookup(|_| Some(" 4 ".into())), Some(4));
        assert_eq!(max_inputs_from_lookup(|_| Some("0".into())), None);
        assert_eq!(max_inputs_from_lookup(|_| Some("many".into())), None);
    }
}
