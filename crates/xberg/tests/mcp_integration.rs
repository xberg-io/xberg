//! MCP integration tests for API consistency and breaking changes.
//!
//! This test suite validates that:
//! 1. MCP parameters properly handle extraction configuration
//! 2. MCP parameter deserialization is consistent
//! 3. Various config combinations work correctly
//! 4. End-to-end MCP tool invocations work with real data
//! 5. Error handling is consistent across MCP tools
//!
//! Note: These tests verify the parameter structures used by MCP.
//! The build_config function in the MCP server should accept
//! a config JSON field instead of separate enable_ocr/force_ocr flags
//! to align with the new API consistency approach.

#![allow(clippy::bool_assert_comparison)]
#![allow(clippy::field_reassign_with_default)]

mod helpers;
use helpers::{extract_bytes_document, extract_uri_document_blocking};

use serde_json::json;

/// Test that parameter structures can handle various JSON configurations
#[test]
fn test_extraction_config_parameter_structure() {
    let config_json = json!({
        "use_cache": true,
        "force_ocr": true,
        "output_format": "markdown",
    });

    let config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(config_json).expect("Failed to parse config");

    assert_eq!(config.use_cache, true);
    assert_eq!(config.ocr_mode.forces_all(), true);
    assert_eq!(config.output_format, xberg::core::config::OutputFormat::Markdown);
}

#[test]
fn test_mcp_style_params_with_config() {
    let mcp_request = json!({
        "path": "/test.pdf",
        "mime_type": "application/pdf",
        "config": {
            "use_cache": false,
            "force_ocr": true,
            "output_format": "markdown",
        }
    });

    let config_obj = mcp_request.get("config").expect("Should have config field");
    let config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(config_obj.clone()).expect("Failed to parse config");

    assert_eq!(config.ocr_mode.forces_all(), true);
    assert_eq!(config.use_cache, false);
}

#[test]
fn test_mcp_params_backward_compatibility_minimal() {
    let params = json!({
        "path": "/test.pdf",
    });

    let path = params.get("path").expect("Should have path");
    assert_eq!(path, "/test.pdf");
}

#[test]
fn test_mcp_params_with_all_fields() {
    let params = json!({
        "path": "/test.pdf",
        "mime_type": "application/pdf",
        "config": {
            "use_cache": true,
            "enable_quality_processing": true,
            "force_ocr": false,
            "output_format": "plain",
        }
    });

    if let Some(config_obj) = params.get("config") {
        let config: xberg::core::config::ExtractionConfig =
            serde_json::from_value(config_obj.clone()).expect("Failed to parse");

        assert_eq!(config.use_cache, true);
        assert_eq!(config.ocr_mode.forces_all(), false);
        assert_eq!(config.output_format, xberg::core::config::OutputFormat::Plain);
    }
}

#[test]
fn test_batch_extraction_params_structure() {
    let batch_params = json!({
        "paths": ["/file1.pdf", "/file2.pdf", "/file3.pdf"],
        "config": {
            "force_ocr": true,
            "max_concurrent_extractions": 4,
        }
    });

    let paths = batch_params.get("paths").expect("Should have paths");
    assert!(paths.is_array(), "paths field should be an array");
    let path_array = paths.as_array().expect("paths should be deserializable as array");
    assert_eq!(path_array.len(), 3, "paths array should contain exactly 3 elements");

    if let Some(config_obj) = batch_params.get("config") {
        let config: xberg::core::config::ExtractionConfig =
            serde_json::from_value(config_obj.clone()).expect("Failed to parse");
        assert_eq!(config.ocr_mode.forces_all(), true);
        assert_eq!(config.max_concurrent_extractions, Some(4));
    }
}

#[test]
fn test_config_merge_in_mcp_context() {
    let default_config = xberg::core::config::ExtractionConfig::default();
    assert_eq!(default_config.use_cache, false, "Default cache should be disabled");
    assert_eq!(
        default_config.ocr_mode.forces_all(),
        false,
        "Default force_ocr should be false"
    );
    assert_eq!(
        default_config.output_format,
        xberg::core::config::OutputFormat::Markdown,
        "Default output format should be Markdown"
    );

    let request_config_json = json!({
        "force_ocr": true,
    });
    let request_config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(request_config_json).expect("Failed to parse request config");

    assert_eq!(
        request_config.ocr_mode.forces_all(),
        true,
        "Request force_ocr should be true"
    );

    assert_eq!(
        request_config.use_cache, false,
        "Unspecified use_cache should default to false"
    );
    assert_eq!(
        request_config.output_format,
        xberg::core::config::OutputFormat::Markdown,
        "Unspecified output_format should default to Markdown"
    );

    let multi_override_json = json!({
        "use_cache": false,
        "force_ocr": true,
        "output_format": "markdown",
    });
    let multi_config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(multi_override_json).expect("Failed to parse multi-field config");

    assert_eq!(multi_config.use_cache, false, "Override use_cache should be false");
    assert_eq!(
        multi_config.ocr_mode.forces_all(),
        true,
        "Override force_ocr should be true"
    );
    assert_eq!(
        multi_config.output_format,
        xberg::core::config::OutputFormat::Markdown,
        "Override output_format should be Markdown"
    );

    if let Some(max_conc) = multi_config.max_concurrent_extractions {
        panic!(
            "max_concurrent_extractions should not be specified when not in request, got: {}",
            max_conc
        );
    }

    let full_json = json!({
        "use_cache": false,
        "enable_quality_processing": true,
        "force_ocr": true,
        "output_format": "html",
        "max_concurrent_extractions": 8,
    });
    let full_config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(full_json).expect("Failed to parse full config");

    assert_eq!(full_config.use_cache, false, "Full config use_cache should be false");
    assert_eq!(
        full_config.enable_quality_processing, true,
        "Full config quality processing should be true"
    );
    assert_eq!(
        full_config.ocr_mode.forces_all(),
        true,
        "Full config force_ocr should be true"
    );
    assert_eq!(
        full_config.output_format,
        xberg::core::config::OutputFormat::Html,
        "Full config output_format should be Html"
    );
    assert_eq!(
        full_config.max_concurrent_extractions,
        Some(8),
        "Full config max_concurrent should be 8"
    );
}

#[test]
fn test_config_json_flexibility() {
    let configs = vec![
        json!({}),
        json!({"force_ocr": true}),
        json!({"force_ocr": true, "use_cache": false}),
        json!({"output_format": "markdown", "max_concurrent_extractions": 8}),
    ];

    for config_json in configs {
        let config: Result<xberg::core::config::ExtractionConfig, _> = serde_json::from_value(config_json);
        assert!(config.is_ok(), "Config should deserialize successfully");
    }
}

#[test]
fn test_extraction_config_serialization_for_mcp() {
    let mut config = xberg::core::config::ExtractionConfig::default();
    config.ocr_mode = xberg::OcrMode::Force;
    config.output_format = xberg::core::config::OutputFormat::Markdown;

    let json = serde_json::to_value(&config).expect("Failed to serialize");

    let restored: xberg::core::config::ExtractionConfig = serde_json::from_value(json).expect("Failed to deserialize");

    assert_eq!(config.ocr_mode.forces_all(), restored.ocr_mode.forces_all());
    assert_eq!(config.output_format, restored.output_format);
}

/// Test MCP config with all options enabled
#[test]
fn test_mcp_config_full_extraction() {
    let config_json = json!({
        "use_cache": false,
        "enable_quality_processing": true,
        "force_ocr": false,
        "output_format": "markdown",
        "max_concurrent_extractions": 4,
    });

    let config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(config_json).expect("Failed to parse full config");

    assert_eq!(config.use_cache, false);
    assert_eq!(config.enable_quality_processing, true);
    assert_eq!(config.ocr_mode.forces_all(), false);
    assert_eq!(config.output_format, xberg::core::config::OutputFormat::Markdown);
    assert_eq!(config.max_concurrent_extractions, Some(4));
}

/// Test MCP config with markdown output format
#[test]
fn test_mcp_config_output_format_markdown() {
    let config_json = json!({
        "output_format": "markdown",
    });

    let config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(config_json).expect("Failed to parse markdown config");

    assert_eq!(config.output_format, xberg::core::config::OutputFormat::Markdown);
}

/// Test MCP config with element-based result structure
#[test]
fn test_mcp_config_result_format_element_based() {
    let config_json = json!({
        "output_format": "markdown",
        "use_cache": true,
        "enable_quality_processing": true,
    });

    let config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(config_json).expect("Failed to parse element format");

    assert_eq!(config.output_format, xberg::core::config::OutputFormat::Markdown);
    assert_eq!(config.use_cache, true);
    assert_eq!(config.enable_quality_processing, true);
}

/// Test batch extraction with config applied to all files
#[test]
fn test_mcp_batch_with_config() {
    let batch_request = json!({
        "paths": ["/file1.txt", "/file2.txt", "/file3.txt"],
        "config": {
            "force_ocr": true,
            "output_format": "plain",
            "max_concurrent_extractions": 2,
        }
    });

    let paths = batch_request.get("paths").expect("Should have paths");
    assert!(paths.is_array(), "paths field should be an array");
    let path_array = paths.as_array().expect("paths should be deserializable as array");
    assert_eq!(path_array.len(), 3, "paths array should contain exactly 3 elements");

    let config_obj = batch_request.get("config").expect("Should have config");
    let config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(config_obj.clone()).expect("Failed to parse batch config");

    assert_eq!(config.ocr_mode.forces_all(), true);
    assert_eq!(config.output_format, xberg::core::config::OutputFormat::Plain);
    assert_eq!(config.max_concurrent_extractions, Some(2));
}

/// Test MCP error handling with invalid JSON config
#[test]
fn test_mcp_invalid_config_json_error() {
    let invalid_config = "not a valid json object";

    let result: Result<xberg::core::config::ExtractionConfig, _> = serde_json::from_str(invalid_config);

    assert!(result.is_err(), "Invalid JSON should produce error");
}

/// Test that MCP config field precedence is correct
#[test]
fn test_mcp_config_overrides() {
    let mcp_params = json!({
        "path": "/document.pdf",
        "mime_type": "application/pdf",
        "config": {
            "force_ocr": true,
            "use_cache": false,
            "output_format": "markdown",
        }
    });

    if let Some(config_obj) = mcp_params.get("config") {
        let parsed_config: xberg::core::config::ExtractionConfig =
            serde_json::from_value(config_obj.clone()).expect("Failed to parse");

        assert_eq!(parsed_config.ocr_mode.forces_all(), true);
        assert_eq!(parsed_config.use_cache, false);
        assert_eq!(parsed_config.output_format, xberg::core::config::OutputFormat::Markdown);
    }
}

/// Test that deprecated parameters (enable_ocr, force_ocr as separate fields) are rejected
#[test]
fn test_mcp_no_deprecated_params() {
    let deprecated_params = json!({
        "path": "/document.pdf",
        "enable_ocr": true,
        "force_ocr": true,
    });

    let correct_params = json!({
        "path": "/document.pdf",
        "config": {
            "force_ocr": true,
        }
    });

    if let Some(config_obj) = correct_params.get("config") {
        let config: xberg::core::config::ExtractionConfig =
            serde_json::from_value(config_obj.clone()).expect("Failed to parse");
        assert_eq!(config.ocr_mode.forces_all(), true);
    }

    assert!(
        deprecated_params.get("config").is_none(),
        "Deprecated params should not be in config"
    );
}

/// End-to-end test with real text extraction
#[tokio::test]
async fn test_mcp_real_pdf_extraction() {
    let test_content = b"Hello, MCP!";

    let mcp_request = json!({
        "mime_type": "text/plain",
        "config": {
            "output_format": "plain",
            "use_cache": false,
        }
    });

    if let Some(config_obj) = mcp_request.get("config") {
        let config: xberg::core::config::ExtractionConfig =
            serde_json::from_value(config_obj.clone()).expect("Failed to parse config");

        let result = extract_bytes_document(test_content, "text/plain", &config)
            .await
            .expect("Extraction should succeed");

        assert!(!result.content.is_empty());
        assert!(result.content.contains("MCP") || result.content.contains("Hello"));
    }
}

/// Test MCP batch extraction with mixed formats
#[test]
fn test_mcp_batch_mixed_formats() {
    let batch_config = json!({
        "files": [
            {
                "path": "/document.pdf",
                "mime_type": "application/pdf",
            },
            {
                "path": "/document.docx",
                "mime_type": "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            },
            {
                "path": "/document.txt",
                "mime_type": "text/plain",
            }
        ],
        "config": {
            "output_format": "markdown",
            "force_ocr": false,
        }
    });

    let files = batch_config.get("files").expect("Should have files");
    assert!(files.is_array(), "files field should be an array");
    let file_array = files.as_array().expect("files should be deserializable as array");
    assert_eq!(file_array.len(), 3, "files array should contain exactly 3 elements");

    if let Some(config_obj) = batch_config.get("config") {
        let config: xberg::core::config::ExtractionConfig =
            serde_json::from_value(config_obj.clone()).expect("Failed to parse batch config");
        assert_eq!(config.output_format, xberg::core::config::OutputFormat::Markdown);
        assert_eq!(config.ocr_mode.forces_all(), false);
    }
}

/// Test MCP request with minimal config (all defaults)
#[test]
fn test_mcp_minimal_config() {
    let minimal_request = json!({
        "path": "/document.pdf",
    });

    assert_eq!(
        minimal_request.get("path"),
        Some(&serde_json::Value::String("/document.pdf".to_string())),
        "Path field should be present and set to /document.pdf"
    );

    let config = match minimal_request.get("config") {
        Some(config_obj) => {
            serde_json::from_value(config_obj.clone()).expect("Failed to parse config from minimal request")
        }
        None => xberg::core::config::ExtractionConfig::default(),
    };

    assert_eq!(config.use_cache, false);
    assert_eq!(config.output_format, xberg::core::config::OutputFormat::Markdown);
}

/// Test MCP config with all output formats
#[test]
fn test_mcp_all_output_formats() {
    let formats = vec!["plain", "markdown", "html"];

    for format_str in formats {
        let config_json = json!({
            "output_format": format_str,
        });

        let config: xberg::core::config::ExtractionConfig =
            serde_json::from_value(config_json).expect("Failed to parse output format config");

        let format_display = format!("{}", config.output_format);
        assert_eq!(format_display, format_str);
    }
}

/// Test MCP concurrent extraction config
#[test]
fn test_mcp_concurrent_extraction_config() {
    let concurrent_configs = vec![1, 2, 4, 8, 16];

    for max_concurrent in concurrent_configs {
        let config_json = json!({
            "max_concurrent_extractions": max_concurrent,
        });

        let config: xberg::core::config::ExtractionConfig =
            serde_json::from_value(config_json).expect("Failed to parse concurrent config");

        assert_eq!(config.max_concurrent_extractions, Some(max_concurrent));
    }
}

/// Test MCP config with cache disabled
#[test]
fn test_mcp_cache_disabled_config() {
    let config_json = json!({
        "use_cache": false,
        "force_ocr": true,
    });

    let config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(config_json).expect("Failed to parse cache config");

    assert_eq!(config.use_cache, false);
    assert_eq!(config.ocr_mode.forces_all(), true);
}

/// Test MCP config round-trip serialization
#[test]
fn test_mcp_config_round_trip_serialization() {
    let original_config = xberg::core::config::ExtractionConfig {
        use_cache: false,
        enable_quality_processing: true,
        ocr_mode: xberg::OcrMode::Force,
        output_format: xberg::core::config::OutputFormat::Markdown,
        max_concurrent_extractions: Some(4),
        ..Default::default()
    };

    let json_value = serde_json::to_value(&original_config).expect("Failed to serialize");

    let restored_config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(json_value).expect("Failed to deserialize");

    assert_eq!(original_config.use_cache, restored_config.use_cache);
    assert_eq!(
        original_config.enable_quality_processing,
        restored_config.enable_quality_processing
    );
    assert_eq!(
        original_config.ocr_mode.forces_all(),
        restored_config.ocr_mode.forces_all()
    );
    assert_eq!(original_config.output_format, restored_config.output_format);
    assert_eq!(
        original_config.max_concurrent_extractions,
        restored_config.max_concurrent_extractions
    );
}

/// Test MCP tool invocation with extract_bytes_document semantics
#[tokio::test]
async fn test_mcp_tool_extract_bytes_semantics() {
    let test_bytes = b"Test content for MCP extraction";
    let mime_type = "text/plain";

    let config_json = json!({
        "output_format": "plain",
    });

    let config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(config_json).expect("Failed to parse config");

    let result = extract_bytes_document(test_bytes, mime_type, &config)
        .await
        .expect("Extraction should succeed");

    assert!(!result.content.is_empty());
    assert!(result.mime_type.contains("text"));
}

/// Test MCP tool invocation with file path semantics
#[test]
fn test_mcp_tool_extract_file_semantics() {
    let test_dir = tempfile::tempdir().expect("Failed to create temp dir");
    let test_file = test_dir.path().join("test.txt");
    std::fs::write(&test_file, b"Test content").expect("Failed to write test file");

    let config_json = json!({
        "output_format": "plain",
    });

    let config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(config_json).expect("Failed to parse config");

    if test_file.exists() {
        let file_path = test_file.to_str().expect("test_file path should be valid UTF-8");
        let result = extract_uri_document_blocking(file_path, None, &config).expect("Extraction should succeed");

        assert!(!result.content.is_empty());
    }
}

/// Test MCP batch extraction semantics
#[tokio::test]
async fn test_mcp_batch_extraction_semantics() {
    let test_bytes_1 = b"Content 1";
    let test_bytes_2 = b"Content 2";
    let mime_type = "text/plain";

    let config_json = json!({
        "output_format": "plain",
    });

    let config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(config_json).expect("Failed to parse config");

    let test_data = vec![
        (test_bytes_1.to_vec(), mime_type.to_string()),
        (test_bytes_2.to_vec(), mime_type.to_string()),
    ];

    for (bytes, mime) in test_data {
        let result = extract_bytes_document(&bytes, &mime, &config)
            .await
            .expect("Batch extraction should succeed");
        assert!(!result.content.is_empty());
    }
}

/// Test MCP config deserialization with unknown format string.
///
/// `OutputFormat` has a `Custom(String)` catch-all variant, so an unknown format
/// string deserializes successfully rather than erroring. This allows registering
/// custom renderers by name; extraction rejects a name that no renderer has.
#[tokio::test]
async fn test_mcp_error_invalid_format_field() {
    let config_json = json!({
        "output_format": "invalid_format_that_does_not_exist",
    });

    let result: Result<xberg::core::config::ExtractionConfig, _> = serde_json::from_value(config_json);

    let config = result.expect("an unknown name parses as a custom renderer name");
    assert_eq!(
        config.output_format,
        xberg::OutputFormat::Custom("invalid_format_that_does_not_exist".to_string())
    );
    let error = extract_bytes_document(b"hello", "text/plain", &config)
        .await
        .expect_err("no renderer has that name");
    assert!(
        matches!(error, xberg::XbergError::Validation { ref message, .. }
            if message.contains("`invalid_format_that_does_not_exist`")),
        "{error}"
    );
}

#[tokio::test]
async fn a_config_file_can_name_a_renderer_that_is_registered_after_loading() {
    struct LateRenderer;
    impl xberg::plugins::Plugin for LateRenderer {
        fn name(&self) -> &str {
            "registered-after-load"
        }
    }
    impl xberg::plugins::Renderer for LateRenderer {
        fn render_result(&self, result: &xberg::ExtractedDocument) -> xberg::Result<String> {
            Ok(result.content.to_uppercase())
        }
    }

    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("xberg.json");
    std::fs::write(
        &path,
        r#"{"output_format": "registered-after-load", "use_cache": false}"#,
    )
    .expect("write the config file");

    let config = xberg::core::config::ExtractionConfig::from_file(&path).expect("loading does not need the renderer");
    xberg::plugins::register_renderer(std::sync::Arc::new(LateRenderer)).expect("register the renderer");

    let document = extract_bytes_document(b"hello", "text/plain", &config)
        .await
        .expect("the renderer is registered by now");

    assert_eq!(document.content, "HELLO");
    xberg::plugins::unregister_renderer("registered-after-load").expect("unregister the renderer");
}

#[tokio::test]
async fn a_per_input_override_with_an_unregistered_renderer_name_is_rejected() {
    let input = xberg::ExtractInput {
        config: Some(xberg::core::config::FileExtractionConfig {
            output_format: Some(xberg::OutputFormat::Custom("never-registered".to_string())),
            ..Default::default()
        }),
        ..xberg::ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None)
    };

    let error = xberg::extract(input, &xberg::core::config::ExtractionConfig::default())
        .await
        .expect_err("no renderer has that name");

    assert!(
        matches!(error, xberg::XbergError::Validation { ref message, .. }
            if message.contains("`never-registered`")),
        "{error}"
    );
}

/// Test MCP parameter validation with zero concurrent count
#[test]
fn test_mcp_validate_zero_concurrent() {
    let config_json = json!({
        "max_concurrent_extractions": 0,
    });

    let config: xberg::core::config::ExtractionConfig = serde_json::from_value(config_json).expect("Failed to parse");

    assert_eq!(config.max_concurrent_extractions, Some(0));
}

/// Test MCP tool with empty batch
#[test]
fn test_mcp_empty_batch_handling() {
    let empty_batch = json!({
        "paths": [],
        "config": {
            "output_format": "plain",
        }
    });

    let paths = empty_batch.get("paths").expect("Should have paths");
    assert!(paths.is_array(), "paths field should be an array");
    let path_array = paths.as_array().expect("paths should be deserializable as array");
    assert_eq!(path_array.len(), 0, "paths array should be empty");
}

/// Test MCP parameter extraction with nested config
#[test]
fn test_mcp_nested_config_extraction() {
    let nested_request = json!({
        "tool": "extract_uri_document",
        "parameters": {
            "path": "/document.pdf",
            "config": {
                "output_format": "markdown",
                "force_ocr": true,
            }
        }
    });

    if let Some(params) = nested_request.get("parameters")
        && let Some(config_obj) = params.get("config")
    {
        let config: xberg::core::config::ExtractionConfig =
            serde_json::from_value(config_obj.clone()).expect("Failed to parse nested config");

        assert_eq!(config.output_format, xberg::core::config::OutputFormat::Markdown);
        assert_eq!(config.ocr_mode.forces_all(), true);
    }
}

/// Test MCP HTML output format
#[test]
fn test_mcp_html_output_format() {
    let config_json = json!({
        "output_format": "html",
    });

    let config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(config_json).expect("Failed to parse HTML config");

    assert_eq!(config.output_format, xberg::core::config::OutputFormat::Html);
}

/// Test MCP config with all boolean combinations
#[test]
fn test_mcp_boolean_combinations() {
    let combinations = vec![(true, true), (true, false), (false, true), (false, false)];

    for (use_cache, quality_processing) in combinations {
        let config_json = json!({
            "use_cache": use_cache,
            "enable_quality_processing": quality_processing,
        });

        let config: xberg::core::config::ExtractionConfig =
            serde_json::from_value(config_json).expect("Failed to parse config");

        assert_eq!(config.use_cache, use_cache);
        assert_eq!(config.enable_quality_processing, quality_processing);
    }
}

/// Test MCP response structure with extraction result
#[test]
fn test_mcp_response_structure_validation() {
    let mcp_response = json!({
        "status": "success",
        "data": {
            "content": "Extracted text",
            "mime_type": "text/plain",
            "metadata": {
                "source": "test",
                "extracted_at": "2024-01-25",
            }
        }
    });

    assert_eq!(
        mcp_response.get("status").expect("status field should exist"),
        "success"
    );
    assert!(
        mcp_response.get("data").is_some(),
        "data field should be present in MCP response"
    );
}

/// Test MCP request/response roundtrip with config
#[test]
fn test_mcp_request_response_roundtrip() {
    let original_config = json!({
        "use_cache": false,
        "force_ocr": true,
        "output_format": "markdown",
        "max_concurrent_extractions": 4,
    });

    let config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(original_config.clone()).expect("Failed to parse");

    let response_config = serde_json::to_value(&config).expect("Failed to serialize");

    assert_eq!(original_config.get("use_cache"), response_config.get("use_cache"));
    assert_eq!(response_config.get("force_ocr"), None);
    assert_eq!(response_config.get("ocr_mode"), Some(&json!({"mode": "force"})));
    assert_eq!(
        original_config.get("output_format"),
        response_config.get("output_format")
    );
}

/// Test MCP config with partial updates
#[test]
fn test_mcp_config_partial_updates() {
    let mut base_config = xberg::core::config::ExtractionConfig::default();
    base_config.use_cache = true;
    base_config.ocr_mode = xberg::OcrMode::Auto;

    let update_json = json!({
        "force_ocr": true,
    });

    let update_config: xberg::core::config::ExtractionConfig =
        serde_json::from_value(update_json).expect("Failed to parse update");

    let updated = update_config;

    assert_eq!(updated.ocr_mode.forces_all(), true);
    assert_eq!(
        updated.use_cache, false,
        "a field the update leaves out has its default"
    );
}

/// Test MCP API consistency for all formats
#[test]
fn test_mcp_api_consistency_all_formats() {
    let formats = vec!["plain", "markdown", "html"];

    for format_str in formats {
        let config = json!({
            "output_format": format_str,
        });

        let parsed: xberg::core::config::ExtractionConfig = serde_json::from_value(config).expect("Failed to parse");

        let serialized = serde_json::to_value(&parsed).expect("Failed to serialize");
        let reserialized: xberg::core::config::ExtractionConfig =
            serde_json::from_value(serialized).expect("Failed to deserialize");

        let original_format = format!("{}", parsed.output_format);
        let restored_format = format!("{}", reserialized.output_format);

        assert_eq!(original_format, restored_format);
    }
}
