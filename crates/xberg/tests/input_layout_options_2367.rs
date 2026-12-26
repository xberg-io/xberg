//! Serde and construction contracts for the per-input options on `ExtractInput`.

use serde_json::{Value, json};
use xberg::{ExtractInput, FileExtractionConfig};

fn input() -> ExtractInput {
    ExtractInput::from_bytes(b"fixture".to_vec(), "text/plain", None)
}

fn with_key(key: &str, value: Value) -> Value {
    let mut item = serde_json::to_value(input()).unwrap();
    item[key] = value;
    item
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn batch_json_accepts_repeated_inputs_and_rejects_non_boolean_options() {
    let config = xberg::ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let mut item = serde_json::to_value(input()).unwrap();
    item["use_layout_for_markdown"] = json!(false);
    let batch = json!([item.clone(), item]).to_string();
    let result = xberg::extract_batch_json(&batch, &config).await.unwrap();
    assert!(result.errors.is_empty());
    assert_eq!(result.results.len(), 2);
    assert_eq!(result.results[0].content.trim(), "fixture");
    assert_eq!(result.results[1].content.trim(), "fixture");

    let malformed = json!([with_key("use_layout_for_markdown", json!("false"))]).to_string();
    let error = xberg::extract_batch_json(&malformed, &config).await.unwrap_err();
    assert!(matches!(error, xberg::XbergError::Validation { .. }));
    assert!(error.to_string().contains("boolean"), "{error}");
}

#[test]
fn constructor_and_default_keep_per_input_options_unspecified() {
    for item in [input(), ExtractInput::default()] {
        assert_eq!(item.use_layout_for_markdown, None);
        assert_eq!(item.pdf_page_limit, None);
    }
}

fn round_trip(setting: Option<bool>) {
    let mut item = input();
    item.use_layout_for_markdown = setting;
    let encoded = serde_json::to_value(&item).unwrap();
    let expected = match setting {
        Some(value) => with_key("use_layout_for_markdown", json!(value)),
        None => serde_json::to_value(input()).unwrap(),
    };
    assert_eq!(encoded, expected);
    let decoded: ExtractInput = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.use_layout_for_markdown, setting);
}

#[test]
fn omitted_layout_round_trip_preserves_omission() {
    round_trip(None);
}

#[test]
fn explicit_false_round_trip_preserves_false() {
    round_trip(Some(false));
}

#[test]
fn explicit_true_round_trip_preserves_true() {
    round_trip(Some(true));
}

#[test]
fn null_layout_is_unspecified_and_canonicalizes_to_omission() {
    let decoded: ExtractInput = serde_json::from_value(with_key("use_layout_for_markdown", Value::Null)).unwrap();
    assert_eq!(decoded.use_layout_for_markdown, None);
    assert_eq!(
        serde_json::to_value(decoded).unwrap(),
        serde_json::to_value(input()).unwrap()
    );
}

#[test]
fn pdf_page_limit_round_trips_and_reaches_the_bytes_factory() {
    let mut item = input();
    item.pdf_page_limit = Some(2);
    let encoded = serde_json::to_value(&item).unwrap();
    assert_eq!(encoded, with_key("pdf_page_limit", json!(2)));
    let decoded: ExtractInput = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.pdf_page_limit, Some(2));

    let from_metadata =
        ExtractInput::from_json_with_bytes(b"fixture".to_vec(), r#"{"pdf_page_limit":3}"#.to_string()).unwrap();
    assert_eq!(from_metadata.pdf_page_limit, Some(3));
}

#[test]
fn the_removed_wrapper_shape_is_rejected() {
    let error = serde_json::from_value::<ExtractInput>(json!({"input": input()})).unwrap_err();
    assert!(error.to_string().contains("unknown field `input`"), "{error}");
}

#[test]
fn malformed_booleans_are_rejected_without_coercion() {
    let invalid = [json!("false"), json!(0), json!(1), json!([]), json!({})];
    assert_eq!(invalid.len(), 5);
    for setting in invalid {
        let error = serde_json::from_value::<ExtractInput>(with_key("use_layout_for_markdown", setting)).unwrap_err();
        assert!(error.to_string().contains("boolean"), "{error}");
    }
}

#[test]
fn extract_input_rejects_unknown_and_duplicate_option_keys() {
    let error = serde_json::from_value::<ExtractInput>(with_key("unknown", json!(true))).unwrap_err();
    assert!(error.to_string().contains("unknown field"));
    let source = r#"{"kind":"uri","uri":"a.pdf","use_layout_for_markdown":true,"use_layout_for_markdown":false}"#;
    let error = serde_json::from_str::<ExtractInput>(source).unwrap_err();
    assert!(error.to_string().contains("duplicate field"));
}

#[test]
fn legacy_file_overrides_remain_strict_and_unchanged() {
    assert_eq!(
        serde_json::to_value(FileExtractionConfig::default()).unwrap(),
        json!({})
    );
    let error = serde_json::from_value::<FileExtractionConfig>(json!({"use_layout_for_markdown":false})).unwrap_err();
    assert!(error.to_string().contains("unknown field"));
    let encoded = serde_json::to_value(input()).unwrap();
    assert!(encoded.get("config").is_none());
}

#[test]
fn extract_input_round_trips_layout_and_config() {
    let mut item = input();
    item.use_layout_for_markdown = Some(false);
    item.config = Some(FileExtractionConfig {
        enable_quality_processing: Some(false),
        ..Default::default()
    });

    let encoded = serde_json::to_value(&item).unwrap();
    assert_eq!(encoded.get("use_layout_for_markdown"), Some(&json!(false)));
    assert!(encoded.get("config").is_some());

    let decoded: ExtractInput = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.use_layout_for_markdown, Some(false));
    assert!(
        decoded
            .config
            .is_some_and(|config| config.enable_quality_processing == Some(false))
    );
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn batch_json_accepts_layout_config_and_page_limit_on_an_input() {
    let config = xberg::ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let batch = json!([{
        "kind": "bytes",
        "bytes": [102, 105],
        "mime_type": "text/plain",
        "use_layout_for_markdown": true,
        "pdf_page_limit": 1,
        "config": {"enable_quality_processing": false}
    }])
    .to_string();

    let result = xberg::extract_batch_json(&batch, &config).await.unwrap();
    assert!(result.errors.is_empty());
    assert_eq!(result.results.len(), 1);
    assert_eq!(result.results[0].content.trim(), "fi");
}
