//! Response validation and merging for structured extraction batches.
//!
//! Validates each batch's vision-LLM JSON response against the schema,
//! then merges by the configured strategy (object merge, array concat, or
//! take-first). Produces merged output with per-batch error tracking.
//! [`MergeMode`] documents what each strategy does with its inputs.
//!
//! The merge strategy is the crate's own [`crate::core::config::MergeMode`]; the
//! caller decides which mode to apply. No preset or policy type crosses this
//! boundary.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::core::config::MergeMode;

/// Outcome of validating and merging a set of batch responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// All batches validated and merged.
    Success,
    /// At least one batch produced output, but some batches or fields failed validation.
    PartialSuccess,
    /// No batch produced recoverable output against the schema.
    SchemaInvalid,
    /// No batches were supplied, or the schema itself was invalid.
    Error,
}

/// Merged structured output plus validation bookkeeping.
pub struct MergedOutput {
    /// The merged JSON value.
    pub merged: serde_json::Value,
    /// Aggregate outcome across all batches.
    pub outcome: Outcome,
    /// Top-level error message, when the whole operation failed.
    pub error_message: Option<String>,
    #[allow(dead_code)]
    /// Per-batch validation/parse errors, surfaced by the orchestrator event payload.
    pub per_batch_errors: Vec<String>,
    /// Confidence score computed after merging (when available from the orchestrator).
    /// Set by the orchestrator after calling `validate_and_merge` + computing signals.
    pub confidence: Option<crate::heuristics::confidence::ExtractionConfidence>,
}

/// Strict validated output alongside explicitly unvalidated original responses.
///
/// Only `validated` has the guarantees of [`validate_and_merge`]. The original
/// responses in `batches` are available for inspection or an explicit downstream
/// recovery policy; they are never passed to citation fusion by this API. A
/// response whose only validation errors are explicit null object members may
/// be retained in `validated` as partial output with its nulls, while `batches`
/// still holds the unchanged original and every validation error.
pub struct ValidationReport {
    /// The unchanged strict batch-validation and merging result.
    pub validated: MergedOutput,
    /// Original responses and diagnostics, in input batch order.
    pub batches: Vec<BatchValidationReport>,
}

/// An original response and its complete batch-local validation diagnostics.
///
/// A response with errors may violate required, whole-document or cross-field
/// constraints. Preserving its fields does not establish that individual leaves
/// are independently valid. Callers must not treat this candidate as validated
/// output, even when some of its fields are useful.
#[derive(Debug, Clone)]
pub struct BatchValidationReport {
    /// Zero-based index in the original response list.
    pub batch_index: usize,
    /// Original input, including malformed JSON strings, without pruning or merging.
    pub unvalidated_response: serde_json::Value,
    /// All validation errors, or an error explaining why validation was impossible.
    pub errors: Vec<ValidationError>,
}

/// One validation or parsing error in a reported batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    /// JSON Pointer within this batch's parsed JSON value, not a merged output.
    /// For string-wrapped JSON this addresses the decoded value. `None` means
    /// parsing or schema construction failed; `Some("")` denotes the root value.
    pub instance_pointer: Option<String>,
    /// Canonical JSON Pointer to the failed schema keyword, including local
    /// reference targets. `None` means no schema keyword could be evaluated.
    pub schema_pointer: Option<String>,
    /// Human-readable validation, parsing or schema-construction failure.
    pub message: String,
}

impl ValidationError {
    fn without_location(message: String) -> Self {
        Self {
            instance_pointer: None,
            schema_pointer: None,
            message,
        }
    }
}

/// Report original candidate responses without weakening strict validation.
///
/// The `validated` result is exactly [`validate_and_merge`]'s result. Every
/// original response is retained separately, including when every batch fails.
/// Diagnostics collect all errors with batch-local instance and schema pointers;
/// fields are neither pruned nor represented as independently validated. JSON
/// Schema drafts, references and combinators retain their original meaning.
/// Schema construction uses the same offline reference policy as the strict API.
/// A batch whose only errors are explicit null object members is recovered with
/// its nulls retained when no batch validates strictly, and its errors remain in
/// both `validated.per_batch_errors` and `batches`.
pub fn validate_and_report(
    raw_responses: Vec<serde_json::Value>,
    schema: &serde_json::Value,
    merge_mode: MergeMode,
) -> ValidationReport {
    let validated = validate_and_merge(raw_responses.clone(), schema, merge_mode);
    let validator = jsonschema::options().offline().build(schema);
    let batches = raw_responses
        .into_iter()
        .enumerate()
        .map(|(batch_index, unvalidated_response)| {
            let errors = match &validator {
                Ok(validator) => response_validation_errors(validator, &unvalidated_response),
                Err(error) => vec![ValidationError::without_location(format!("schema is invalid: {error}"))],
            };
            BatchValidationReport {
                batch_index,
                unvalidated_response,
                errors,
            }
        })
        .collect();
    ValidationReport { validated, batches }
}

fn response_validation_errors(validator: &jsonschema::Validator, response: &serde_json::Value) -> Vec<ValidationError> {
    let normalized = if response.is_string() {
        match normalize_response(response.clone()) {
            Ok(value) => Cow::Owned(value),
            Err(message) => return vec![ValidationError::without_location(message)],
        }
    } else {
        Cow::Borrowed(response)
    };
    validator
        .iter_errors(normalized.as_ref())
        .map(|error| ValidationError {
            instance_pointer: Some(error.instance_path().to_string()),
            schema_pointer: Some(error.schema_path().to_string()),
            message: error.to_string(),
        })
        .collect()
}

/// Validate each raw response and merge by the configured strategy.
///
/// # Arguments
/// * `raw_responses` - Vision-LLM JSON responses (already parsed as `serde_json::Value`)
/// * `schema` - JSON Schema for validation; its declared `$schema` draft is honored. ~keep
/// * `merge_mode` - Merging strategy
///
/// Callers that normalize model responses before validation must preserve
/// explicit null object members for this recovery to apply.
///
/// # Behavior
/// - Each response is validated against the schema using the `jsonschema` validator
/// - Merge strategy applied to all strictly validated batches, or to batches whose
///   only errors are explicit null object members when no batch validates strictly
///   (the nulls are retained as blanks and every error is reported)
/// - Missing required fields, wrong non-null values and other schema violations
///   still reject the batch
/// - Per-batch validation failures collected in `per_batch_errors` (one entry per error)
/// - A batch of the wrong JSON type for the merge mode (not an object under
///   `ObjectMerge`, not an array under `ArrayConcat`) is left out of the merge and
///   reported in `per_batch_errors`; when no batch is left the outcome is `SchemaInvalid`
/// - Outcome determined by validation/merge success rate
pub fn validate_and_merge(
    raw_responses: Vec<serde_json::Value>,
    schema: &serde_json::Value,
    merge_mode: MergeMode,
) -> MergedOutput {
    if raw_responses.is_empty() {
        return unmerged(Outcome::Error, "no batches returned".to_string(), vec![]);
    }

    let validator = match jsonschema::options().offline().build(schema) {
        Ok(v) => v,
        Err(e) => {
            return unmerged(Outcome::Error, format!("schema is invalid: {}", e), vec![]);
        }
    };

    let (strictly_valid_batches, blank_only_batches, mut per_batch_errors) =
        validate_responses(raw_responses, &validator);

    let validated_batches = if !strictly_valid_batches.is_empty() {
        strictly_valid_batches
    } else if !blank_only_batches.is_empty() {
        blank_only_batches
    } else {
        return unmerged(
            Outcome::SchemaInvalid,
            "all batches failed schema validation".to_string(),
            per_batch_errors,
        );
    };

    let (merged, mismatches) = merge_validated(validated_batches, merge_mode);
    per_batch_errors.extend(
        mismatches
            .into_iter()
            .map(|(idx, message)| format!("batch {}: {}", idx, message)),
    );

    let Some(merged) = merged else {
        return unmerged(
            Outcome::SchemaInvalid,
            "no batch matches the merge mode".to_string(),
            per_batch_errors,
        );
    };

    let outcome = if per_batch_errors.is_empty() {
        Outcome::Success
    } else {
        Outcome::PartialSuccess
    };

    MergedOutput {
        merged,
        outcome,
        error_message: None,
        per_batch_errors,
        confidence: None,
    }
}

/// A result that carries no merged value.
fn unmerged(outcome: Outcome, message: String, per_batch_errors: Vec<String>) -> MergedOutput {
    MergedOutput {
        merged: serde_json::Value::Null,
        outcome,
        error_message: Some(message),
        per_batch_errors,
        confidence: None,
    }
}

/// Batch values paired with their position in the original response list.
type IndexedBatches = Vec<(usize, serde_json::Value)>;

fn validate_responses(
    raw_responses: Vec<serde_json::Value>,
    validator: &jsonschema::Validator,
) -> (IndexedBatches, IndexedBatches, Vec<String>) {
    let mut strictly_valid_batches = Vec::new();
    let mut blank_only_batches = Vec::new();
    let mut per_batch_errors = Vec::new();

    for (idx, raw) in raw_responses.into_iter().enumerate() {
        let value = match normalize_response(raw) {
            Ok(v) => v,
            Err(e) => {
                per_batch_errors.push(format!("batch {}: {}", idx, e));
                continue;
            }
        };

        let errors: Vec<_> = validator.iter_errors(&value).collect();
        if errors.is_empty() {
            strictly_valid_batches.push((idx, value));
            continue;
        }
        let blank_only = errors.iter().all(|error| is_blank_object_member(&value, error));
        for error in &errors {
            per_batch_errors.push(format_batch_validation_error(idx, error));
        }
        if blank_only {
            blank_only_batches.push((idx, value));
        }
    }

    (strictly_valid_batches, blank_only_batches, per_batch_errors)
}

/// Whether an error is a null value in an object member, which can represent a blank field.
fn is_blank_object_member(value: &serde_json::Value, error: &jsonschema::ValidationError<'_>) -> bool {
    use jsonschema::error::ValidationErrorKind;

    if !matches!(
        error.kind(),
        ValidationErrorKind::Type { .. } | ValidationErrorKind::Enum { .. } | ValidationErrorKind::Constant { .. }
    ) {
        return false;
    }
    if !error.instance().is_null() {
        return false;
    }
    let pointer = error.instance_path().to_string();
    let Some((parent, _)) = pointer.rsplit_once('/') else {
        return false;
    };
    matches!(value.pointer(parent), Some(serde_json::Value::Object(_)))
}

fn format_batch_validation_error(idx: usize, error: &jsonschema::ValidationError<'_>) -> String {
    let message = error.to_string();
    let pointer = error.instance_path().to_string();
    if pointer.is_empty() {
        format!("batch {}: schema validation failed: {}", idx, message)
    } else {
        format!("batch {}: schema validation failed: {} (at {})", idx, message, pointer)
    }
}

/// Normalize a response value: if it's a string, try to parse as JSON.
fn normalize_response(value: serde_json::Value) -> Result<serde_json::Value, String> {
    match value {
        serde_json::Value::String(s) => {
            serde_json::from_str(&s).map_err(|e| format!("failed to parse string as JSON: {}", e))
        }
        other => Ok(other),
    }
}

pub(super) fn merge_unvalidated_batches(
    batches: &mut [BatchValidationReport],
    merge_mode: MergeMode,
) -> Option<serde_json::Value> {
    let mut candidates = Vec::new();
    for (position, batch) in batches.iter_mut().enumerate() {
        match normalize_response(batch.unvalidated_response.clone()) {
            Ok(candidate) => candidates.push((position, candidate)),
            Err(message) => {
                if !batch.errors.iter().any(|error| error.message == message) {
                    batch.errors.push(ValidationError::without_location(message));
                }
            }
        }
    }
    let (merged, mismatches) = merge_validated(candidates, merge_mode);
    for (position, message) in mismatches {
        batches[position]
            .errors
            .push(ValidationError::without_location(message));
    }
    merged
}

/// Merge batches by merge mode.
///
/// Returns the merged value, `None` when no batch could be merged, and one
/// message for each batch whose JSON type the mode cannot merge.
fn merge_validated(
    batches: IndexedBatches,
    merge_mode: MergeMode,
) -> (Option<serde_json::Value>, Vec<(usize, String)>) {
    use crate::core::config::MergeMode::*;

    let (mode_name, expected, accepts): (_, _, fn(&serde_json::Value) -> bool) = match merge_mode {
        ObjectMerge => ("object_merge", "object", serde_json::Value::is_object),
        ArrayConcat => ("array_concat", "array", serde_json::Value::is_array),
        ObjectFirst => return (first_non_empty(batches), Vec::new()),
    };

    let mut merged: Option<serde_json::Value> = None;
    let mut mismatches = Vec::new();
    for (idx, batch) in batches {
        if !accepts(&batch) {
            mismatches.push((
                idx,
                format!(
                    "merge mode {mode_name} needs a JSON {expected}, got {}",
                    json_type_name(&batch)
                ),
            ));
            continue;
        }
        match merged.as_mut() {
            Some(result) => deep_merge(result, batch),
            None => merged = Some(batch),
        }
    }
    (merged, mismatches)
}

/// Fill the gaps of `into` from `from`: a `null` takes the later value, objects
/// merge member by member, arrays concatenate and any other earlier value stays.
fn deep_merge(into: &mut serde_json::Value, from: serde_json::Value) {
    use serde_json::Value;

    match (into, from) {
        (slot, value) if slot.is_null() => *slot = value,
        (Value::Object(into), Value::Object(from)) => {
            for (key, value) in from {
                match into.get_mut(&key) {
                    Some(slot) => deep_merge(slot, value),
                    None => {
                        into.insert(key, value);
                    }
                }
            }
        }
        (Value::Array(into), Value::Array(from)) => into.extend(from),
        _ => {}
    }
}

/// The first batch that holds a value, or the first batch when none does.
fn first_non_empty(mut batches: IndexedBatches) -> Option<serde_json::Value> {
    if batches.is_empty() {
        return None;
    }
    let position = batches
        .iter()
        .position(|(_, value)| !is_empty_value(value))
        .unwrap_or(0);
    Some(batches.swap_remove(position).1)
}

/// `null`, a blank string, or a container whose members are all empty.
fn is_empty_value(value: &serde_json::Value) -> bool {
    use serde_json::Value;

    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.iter().all(is_empty_value),
        Value::Object(members) => members.values().all(is_empty_value),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

fn json_type_name(value: &serde_json::Value) -> &'static str {
    use serde_json::Value;

    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
#[path = "schema_report_tests.rs"]
mod report_tests;

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;
    use std::time::Duration;
    use web_time::Instant;

    use super::*;

    const SCHEMA_SERVER_TIMEOUT: Duration = Duration::from_secs(2);
    const SCHEMA_SERVER_POLL_INTERVAL: Duration = Duration::from_millis(5);

    fn serve_schema_once() -> (String, std::net::SocketAddr, thread::JoinHandle<bool>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback schema server");
        listener.set_nonblocking(true).expect("make schema server nonblocking");
        let address = listener.local_addr().expect("read schema server address");
        let handle = thread::spawn(move || {
            let deadline = Instant::now() + SCHEMA_SERVER_TIMEOUT;
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // On BSD-derived systems (macOS) an accepted socket INHERITS O_NONBLOCK
                        // from its listener; on Linux it does not. Without this the read below
                        // returns EAGAIN immediately instead of honouring the timeout, so the
                        // server thread panics and the test fails only on macOS. ~keep
                        stream
                            .set_nonblocking(false)
                            .expect("make accepted schema stream blocking");
                        stream
                            .set_read_timeout(Some(SCHEMA_SERVER_TIMEOUT))
                            .expect("set schema request timeout");
                        let mut request_prefix = [0_u8; b"TEST SHUTDOWN".len()];
                        stream
                            .read_exact(&mut request_prefix)
                            .expect("read schema request prefix");
                        if request_prefix == *b"TEST SHUTDOWN" {
                            return false;
                        }

                        let body = r#"{"type":"object"}"#;
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .expect("write schema response");
                        return true;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        if Instant::now() >= deadline {
                            return false;
                        }
                        thread::sleep(SCHEMA_SERVER_POLL_INTERVAL);
                    }
                    Err(error) => panic!("accept schema request: {error}"),
                }
            }
        });
        (format!("http://{address}/schema.json"), address, handle)
    }

    #[test]
    fn object_merge_happy_path() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "age": { "type": "number" }
            }
        });

        let batch1 = serde_json::json!({"name": "Alice"});
        let batch2 = serde_json::json!({"age": 30});

        let result = validate_and_merge(vec![batch1, batch2], &schema, MergeMode::ObjectMerge);

        assert_eq!(result.outcome, Outcome::Success);
        assert_eq!(result.per_batch_errors.len(), 0);
        assert_eq!(result.merged.get("name").map(|v| v.as_str()), Some(Some("Alice")));
        assert_eq!(result.merged.get("age").map(|v| v.as_u64()), Some(Some(30)));
    }

    #[test]
    fn object_merge_with_one_invalid_batch() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" }
            }
        });

        let batch1 = serde_json::json!({"name": "Alice"});
        let batch2 = serde_json::json!({"name": 123});

        let result = validate_and_merge(vec![batch1, batch2], &schema, MergeMode::ObjectMerge);

        assert_eq!(result.outcome, Outcome::PartialSuccess);
        assert_eq!(result.per_batch_errors.len(), 1);
        assert!(result.per_batch_errors[0].contains("batch 1"));
        assert_eq!(result.merged.get("name").map(|v| v.as_str()), Some(Some("Alice")));
    }

    #[test]
    fn array_concat_happy_path() {
        let schema = serde_json::json!({
            "type": "array",
            "items": { "type": "object" }
        });

        let batch1 = serde_json::json!([{"id": 1}]);
        let batch2 = serde_json::json!([{"id": 2}]);

        let result = validate_and_merge(vec![batch1, batch2], &schema, MergeMode::ArrayConcat);

        assert_eq!(result.outcome, Outcome::Success);
        assert_eq!(result.per_batch_errors.len(), 0);
        assert!(result.merged.is_array());
        let arr = result.merged.as_array().unwrap();
        assert_eq!(arr.len(), 2);
    }

    #[test]
    fn object_first_ignores_later_batches() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "value": { "type": "string" }
            }
        });

        let batch1 = serde_json::json!({"value": "first"});
        let batch2 = serde_json::json!({"value": "second"});

        let result = validate_and_merge(vec![batch1, batch2], &schema, MergeMode::ObjectFirst);

        assert_eq!(result.outcome, Outcome::Success);
        assert_eq!(result.merged.get("value").map(|v| v.as_str()), Some(Some("first")));
    }

    #[test]
    fn blank_required_table_cells_keep_valid_rows_and_report_each_field() {
        let schema = serde_json::json!({
            "type": "array",
            "items": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer" },
                    "label": { "type": "string" },
                    "amount": { "type": "string" }
                },
                "required": ["id", "label", "amount"]
            }
        });
        let rows = serde_json::json!([
            {"id": 1, "label": "first", "amount": "10"},
            {"id": 2, "label": null, "amount": null},
            {"id": 3, "label": "third", "amount": "30"}
        ]);

        let result = validate_and_merge(vec![rows.clone()], &schema, MergeMode::ArrayConcat);

        assert_eq!(result.outcome, Outcome::PartialSuccess);
        assert_eq!(result.merged, rows);
        assert_eq!(result.error_message, None);
        assert_eq!(result.per_batch_errors.len(), 2);
        let errors = result.per_batch_errors.join("\n");
        assert!(errors.contains("/1/label"), "{errors}");
        assert!(errors.contains("/1/amount"), "{errors}");
        assert!(
            result
                .per_batch_errors
                .iter()
                .all(|error| error.starts_with("batch 0: schema validation failed: ")),
            "{errors}"
        );
        assert!(errors.contains("(at /1/label)"), "{errors}");
        assert!(errors.contains("(at /1/amount)"), "{errors}");
    }

    #[test]
    fn blank_null_enum_and_const_fields_keep_partial_output() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "status": { "enum": ["open", "closed"] },
                "kind": { "const": "invoice" }
            },
            "required": ["name"]
        });
        let response = serde_json::json!({"name": "Alice", "status": null, "kind": null});

        let result = validate_and_merge(vec![response.clone()], &schema, MergeMode::ObjectMerge);

        assert_eq!(result.outcome, Outcome::PartialSuccess);
        assert_eq!(result.merged, response);
        assert_eq!(result.per_batch_errors.len(), 2);
        let errors = result.per_batch_errors.join("\n");
        assert!(errors.contains("(at /status)"), "{errors}");
        assert!(errors.contains("(at /kind)"), "{errors}");
    }

    #[test]
    fn blank_null_fields_with_cross_field_errors_stay_invalid() {
        let cross_field_schemas = [
            serde_json::json!({
                "type": "object",
                "properties": {"name": { "type": "string" }, "other": { "type": "string" }},
                "oneOf": [
                    {"required": ["name"]},
                    {"required": ["other"]}
                ]
            }),
            serde_json::json!({
                "type": "object",
                "properties": {"name": { "type": "string" }, "other": { "type": "string" }},
                "anyOf": [
                    {
                        "properties": {"name": { "type": "string" }},
                        "required": ["name"]
                    },
                    {
                        "properties": {"other": { "type": "integer" }},
                        "required": ["other"]
                    }
                ]
            }),
            serde_json::json!({
                "type": "object",
                "properties": {"name": { "type": "string" }, "other": { "type": "string" }},
                "not": {"required": ["other"]}
            }),
        ];
        for schema in cross_field_schemas {
            let response = serde_json::json!({"name": null, "other": "present"});
            let result = validate_and_merge(vec![response], &schema, MergeMode::ObjectMerge);

            assert_eq!(result.outcome, Outcome::SchemaInvalid, "{schema}");
            assert_eq!(result.merged, serde_json::Value::Null, "{schema}");
        }
    }

    #[test]
    fn blank_recovery_keeps_genuine_schema_violations_invalid() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "age": { "type": "integer" }
            },
            "required": ["name"]
        });
        for invalid in [
            serde_json::json!({"name": 7}),
            serde_json::json!({}),
            serde_json::json!({"name": null, "age": "not a number"}),
        ] {
            let result = validate_and_merge(vec![invalid], &schema, MergeMode::ObjectMerge);
            assert_eq!(result.outcome, Outcome::SchemaInvalid);
            assert_eq!(result.merged, serde_json::Value::Null);
        }

        let array_schema = serde_json::json!({
            "type": "array",
            "items": { "type": "string" }
        });
        let result = validate_and_merge(
            vec![serde_json::json!(["valid", null])],
            &array_schema,
            MergeMode::ArrayConcat,
        );
        assert_eq!(result.outcome, Outcome::SchemaInvalid);
        assert_eq!(result.merged, serde_json::Value::Null);
    }

    #[test]
    fn all_invalid_returns_schema_invalid() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "count": { "type": "number" }
            },
            "required": ["count"]
        });

        let batch1 = serde_json::json!({"count": "not a number"});
        let batch2 = serde_json::json!({"count": "also not a number"});

        let result = validate_and_merge(vec![batch1, batch2], &schema, MergeMode::ObjectMerge);

        assert_eq!(result.outcome, Outcome::SchemaInvalid);
        assert_eq!(
            result.error_message,
            Some("all batches failed schema validation".to_string())
        );
        assert_eq!(result.merged, serde_json::Value::Null);
        assert_eq!(result.per_batch_errors.len(), 2);
    }

    #[test]
    fn empty_batches_returns_error() {
        let schema = serde_json::json!({"type": "object"});
        let result = validate_and_merge(vec![], &schema, MergeMode::ObjectMerge);

        assert_eq!(result.outcome, Outcome::Error);
        assert_eq!(result.error_message, Some("no batches returned".to_string()));
        assert_eq!(result.merged, serde_json::Value::Null);
    }

    #[test]
    fn string_wrapped_json_is_normalized() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "key": { "type": "string" }
            }
        });

        let batch_as_string = serde_json::json!(r#"{"key": "value"}"#);
        let result = validate_and_merge(vec![batch_as_string], &schema, MergeMode::ObjectMerge);

        assert_eq!(result.outcome, Outcome::Success);
        assert_eq!(result.merged.get("key").map(|v| v.as_str()), Some(Some("value")));
    }

    #[test]
    fn should_honor_the_schema_declared_draft() {
        let schema = serde_json::json!({
            "$schema": "http://json-schema.org/draft-07/schema#",
            "type": "array",
            "items": [
                { "type": "string" },
                { "type": "integer" }
            ],
            "additionalItems": false
        });

        let result = validate_and_merge(vec![serde_json::json!(["entry", 7])], &schema, MergeMode::ArrayConcat);

        assert_eq!(result.outcome, Outcome::Success);
        assert_eq!(result.merged, serde_json::json!(["entry", 7]));
    }

    #[test]
    fn should_reject_remote_schema_references_without_http_access() {
        let (schema_url, address, server) = serve_schema_once();
        let schema = serde_json::json!({"$ref": schema_url});
        let result = validate_and_merge(vec![serde_json::json!({})], &schema, MergeMode::ObjectMerge);
        if let Ok(mut shutdown) = TcpStream::connect(address) {
            shutdown.write_all(b"TEST SHUTDOWN").expect("stop schema server");
        }
        let was_accessed = server.join().expect("join schema server");

        assert!(!was_accessed, "schema compilation must not access remote HTTP targets");
        assert_eq!(result.outcome, Outcome::Error);
        assert!(
            result
                .error_message
                .as_deref()
                .is_some_and(|message| message.contains("Retrieval is disabled")),
            "offline rejection must explain that retrieval is disabled: {:?}",
            result.error_message
        );
    }

    #[test]
    fn should_reject_file_schema_references_when_the_target_exists() {
        let mut target = tempfile::NamedTempFile::new().expect("create referenced schema file");
        target
            .write_all(br#"{"type":"object"}"#)
            .expect("write referenced schema");
        let schema_url = url::Url::from_file_path(target.path())
            .expect("convert referenced schema path to file URL")
            .to_string();
        let schema = serde_json::json!({"$ref": schema_url});

        let result = validate_and_merge(vec![serde_json::json!({})], &schema, MergeMode::ObjectMerge);

        assert_eq!(result.outcome, Outcome::Error);
        assert!(
            result
                .error_message
                .as_deref()
                .is_some_and(|message| message.contains("Retrieval is disabled")),
            "offline rejection must explain that retrieval is disabled: {:?}",
            result.error_message
        );
    }

    #[test]
    fn should_allow_in_document_schema_references_offline() {
        let schema = serde_json::json!({
            "$defs": { "identifier": { "type": "string" } },
            "type": "object",
            "properties": { "id": { "$ref": "#/$defs/identifier" } },
            "required": ["id"]
        });

        let result = validate_and_merge(
            vec![serde_json::json!({"id": "document-1"})],
            &schema,
            MergeMode::ObjectMerge,
        );

        assert_eq!(result.outcome, Outcome::Success);

        let invalid_result = validate_and_merge(vec![serde_json::json!({"id": 42})], &schema, MergeMode::ObjectMerge);
        assert_eq!(invalid_result.outcome, Outcome::SchemaInvalid);
    }

    #[test]
    fn object_merge_is_deep_and_keeps_the_earlier_value() {
        let schema = serde_json::json!({"type": "object"});
        let batches = vec![
            serde_json::json!({"a": {"x": 1}, "n": "first", "r": [1]}),
            serde_json::json!({"a": {"y": 2, "x": 9}, "b": 3, "n": "second", "r": [2]}),
        ];

        let result = validate_and_merge(batches, &schema, MergeMode::ObjectMerge);

        assert_eq!(result.outcome, Outcome::Success);
        assert_eq!(
            result.merged,
            serde_json::json!({"a": {"x": 1, "y": 2}, "b": 3, "n": "first", "r": [1, 2]})
        );
    }

    #[test]
    fn object_merge_fills_a_null_from_a_later_batch() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {"n": {"type": ["string", "null"]}, "e": {"type": "string"}}
        });
        let batches = vec![
            serde_json::json!({"n": null, "e": ""}),
            serde_json::json!({"n": "x", "e": "later"}),
        ];

        let result = validate_and_merge(batches, &schema, MergeMode::ObjectMerge);

        assert_eq!(result.outcome, Outcome::Success);
        assert_eq!(result.merged, serde_json::json!({"n": "x", "e": ""}));
    }

    #[test]
    fn object_first_skips_empty_batches() {
        let batches = vec![
            serde_json::json!({}),
            serde_json::json!({"v": null, "l": ["  "]}),
            serde_json::json!({"v": "a"}),
            serde_json::json!({"v": "b"}),
        ];

        let result = validate_and_merge(batches, &serde_json::json!({}), MergeMode::ObjectFirst);

        assert_eq!(result.outcome, Outcome::Success);
        assert_eq!(result.merged, serde_json::json!({"v": "a"}));
    }

    #[test]
    fn object_first_keeps_the_first_batch_when_all_are_empty() {
        let batches = vec![serde_json::json!({"v": null}), serde_json::json!({})];

        let result = validate_and_merge(batches, &serde_json::json!({}), MergeMode::ObjectFirst);

        assert_eq!(result.merged, serde_json::json!({"v": null}));
    }

    #[test]
    fn a_batch_of_the_wrong_type_for_the_merge_mode_is_reported() {
        let batches = vec![serde_json::json!({"a": 1}), serde_json::json!([1])];

        let result = validate_and_merge(batches, &serde_json::json!({}), MergeMode::ObjectMerge);

        assert_eq!(result.outcome, Outcome::PartialSuccess);
        assert_eq!(result.merged, serde_json::json!({"a": 1}));
        assert_eq!(
            result.per_batch_errors,
            vec!["batch 1: merge mode object_merge needs a JSON object, got array".to_string()]
        );
    }

    #[test]
    fn no_batch_of_the_right_type_is_schema_invalid() {
        let result = validate_and_merge(
            vec![serde_json::json!({"a": 1})],
            &serde_json::json!({}),
            MergeMode::ArrayConcat,
        );

        assert_eq!(result.outcome, Outcome::SchemaInvalid);
        assert_eq!(result.merged, serde_json::Value::Null);
        assert_eq!(
            result.error_message,
            Some("no batch matches the merge mode".to_string())
        );
        assert_eq!(
            result.per_batch_errors,
            vec!["batch 0: merge mode array_concat needs a JSON array, got object".to_string()]
        );
    }

    #[test]
    fn a_wrong_typed_candidate_is_reported_on_its_own_batch() {
        let report = validate_and_report(
            vec![serde_json::json!({"a": 1}), serde_json::json!(7)],
            &serde_json::json!({}),
            MergeMode::ObjectMerge,
        );
        let mut batches = report.batches;

        let candidate = merge_unvalidated_batches(&mut batches, MergeMode::ObjectMerge);

        assert_eq!(candidate, Some(serde_json::json!({"a": 1})));
        assert!(batches[0].errors.is_empty());
        assert_eq!(
            batches[1].errors,
            vec![ValidationError::without_location(
                "merge mode object_merge needs a JSON object, got number".to_string()
            )]
        );
    }
}
