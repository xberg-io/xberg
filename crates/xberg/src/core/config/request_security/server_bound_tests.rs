//! A request that drops a section does not lift the server's limits from a per-input override.

use serde_json::json;

use super::adopt_file_operator_policy;
use crate::core::config::{ExtractionConfig, FileExtractionConfig};

#[test]
fn should_hold_a_per_input_override_to_the_server_limits_when_the_request_drops_the_section() {
    let operator: ExtractionConfig = serde_json::from_value(json!({
        "keywords": {"max_input_bytes": 10},
        "pdf_options": {"plan_regions": {"max_segments": 10}}
    }))
    .expect("operator config");
    let caller = json!({"keywords": null, "pdf_options": null});
    let effective = super::resolve_caller_extraction_config(&operator, Some(&caller))
        .map_err(|error| error.reason)
        .expect("caller config resolves");
    let mut file: FileExtractionConfig = serde_json::from_value(json!({
        "keywords": {"max_input_bytes": 1000},
        "pdf_options": {"plan_regions": {"max_segments": 1000}}
    }))
    .expect("file config");

    adopt_file_operator_policy(&mut file, &effective);
    super::adopt_file_operator_bounds(&mut file, &operator);

    assert_eq!(file.keywords.map(|keywords| keywords.max_input_bytes), Some(10));
    assert_eq!(
        file.pdf_options
            .and_then(|pdf| pdf.plan_regions)
            .map(|regions| regions.max_segments),
        Some(10)
    );
}

#[test]
fn should_hold_a_per_input_embed_timeout_to_the_server_value_when_the_request_drops_chunking() {
    let operator: ExtractionConfig =
        serde_json::from_value(json!({"chunking": {"embedding": {"embed_timeout_secs": 30}}}))
            .expect("operator config");
    let effective = super::resolve_caller_extraction_config(&operator, Some(&json!({"chunking": null})))
        .map_err(|error| error.reason)
        .expect("caller config resolves");
    let mut file: FileExtractionConfig =
        serde_json::from_value(json!({"chunking": {"embedding": {"embed_timeout_secs": 3600}}})).expect("file config");

    adopt_file_operator_policy(&mut file, &effective);
    super::adopt_file_operator_bounds(&mut file, &operator);

    let embedding = file.chunking.and_then(|chunking| chunking.embedding);
    assert_eq!(embedding.map(|embedding| embedding.embed_timeout_secs), Some(30));
}

#[cfg(feature = "transcription-types")]
#[test]
fn should_hold_a_per_input_override_to_the_server_transcription_limits_when_the_request_drops_the_section() {
    let operator: ExtractionConfig = serde_json::from_value(json!({"transcription": {
        "max_duration_ms": 1000,
        "max_bytes": 2000,
        "transcription_timeout_secs": 30,
        "allow_network": false,
        "verify_hash": true
    }}))
    .expect("operator config");
    let effective = super::resolve_caller_extraction_config(&operator, Some(&json!({"transcription": null})))
        .map_err(|error| error.reason)
        .expect("caller config resolves");
    let mut file: FileExtractionConfig = serde_json::from_value(json!({"transcription": {
        "max_duration_ms": 100_000,
        "max_bytes": 200_000,
        "transcription_timeout_secs": 3600,
        "allow_network": true,
        "verify_hash": false
    }}))
    .expect("file config");

    adopt_file_operator_policy(&mut file, &effective);
    super::adopt_file_operator_bounds(&mut file, &operator);

    assert_eq!(
        file.transcription.map(|transcription| (
            transcription.max_duration_ms,
            transcription.max_bytes,
            transcription.transcription_timeout_secs,
            transcription.allow_network,
            transcription.verify_hash,
        )),
        Some((Some(1000), Some(2000), 30, false, true))
    );
}
