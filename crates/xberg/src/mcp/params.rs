//! MCP request parameter types.
//!
//! This module defines the parameter structures for all MCP tool calls.

use rmcp::schemars;

/// Wire format of a tool response.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ResponseFormat {
    /// Compact JSON.
    Json,
    /// TOON.
    Toon,
}

impl ResponseFormat {
    /// Every format, in the order completions offer them.
    pub(super) const ALL: [Self; 2] = [Self::Json, Self::Toon];

    /// The name the `response_format` parameter takes.
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Toon => "toon",
        }
    }
}

#[cfg_attr(alef, alef(skip))]
/// Request parameters for unified extraction.
#[derive(Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct ExtractParams {
    /// Unified extraction input: bytes or URI.
    #[schemars(schema_with = "extract_input_schema")]
    pub input: serde_json::Value,
    /// Extraction configuration (JSON object)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<serde_json::Value>,
    /// Password for encrypted PDFs
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_password: Option<String>,
    /// Wire format for the response: "json" (default) or "toon"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<ResponseFormat>,
    /// Most characters of the text block to return (default 100000, at most 1000000)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_chars: Option<usize>,
}
#[cfg_attr(alef, alef(skip))]
/// Request parameters for unified batch extraction.
#[derive(Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct ExtractBatchParams {
    /// Unified extraction inputs: bytes and/or URIs.
    #[schemars(schema_with = "extract_inputs_schema")]
    pub inputs: Vec<serde_json::Value>,
    /// Extraction configuration (JSON object)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<serde_json::Value>,
    /// Password for encrypted PDFs
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_password: Option<String>,
    /// Wire format for the response: "json" (default) or "toon"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<ResponseFormat>,
    /// Most characters of the text block to return (default 100000, at most 1000000)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_chars: Option<usize>,
}

/// Request parameters for MIME type detection.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct DetectMimeTypeParams {
    /// Path to the file
    pub path: String,
    /// Judge the type by the file's content, refined by its extension, instead of by the
    /// extension alone (default: true)
    #[serde(default = "default_use_content")]
    pub use_content: bool,
}

fn default_use_content() -> bool {
    true
}

/// Empty parameters for tools that take no arguments.
///
/// This generates `{"type": "object", "properties": {}}` which is required by
/// the MCP specification, unlike `()` which generates `{"const": null}`.
#[derive(Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct EmptyParams {}

/// Request parameters for cache warm (model download).
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct CacheWarmParams {
    /// Download all embedding model presets
    #[serde(default)]
    pub all_embeddings: bool,
    /// Specific embedding preset name to download (e.g. "balanced", "fast", "quality")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embedding_model: Option<String>,
    /// Download every reranker model preset
    #[serde(default)]
    pub all_reranker_models: bool,
    /// Specific reranker preset to download
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reranker_model: Option<String>,
    /// Download every sparse embedding model preset
    #[serde(default)]
    pub all_sparse_embedding_models: bool,
    /// Specific sparse embedding preset to download
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sparse_embedding_model: Option<String>,
    /// Download every late-interaction model preset
    #[serde(default)]
    pub all_late_interaction_models: bool,
    /// Specific late-interaction preset to download
    #[serde(skip_serializing_if = "Option::is_none")]
    pub late_interaction_model: Option<String>,
    /// Download every Whisper transcription model
    #[serde(default)]
    pub all_whisper_models: bool,
    /// Specific Whisper model to download: tiny, base, small, medium or large_v3
    #[serde(skip_serializing_if = "Option::is_none")]
    pub whisper_model: Option<String>,
    /// Download the default GLiNER NER model into the standard Hugging Face cache
    #[serde(default)]
    pub ner: bool,
    /// Download every known GLiNER NER model into the standard Hugging Face cache
    #[serde(default)]
    pub all_ner_models: bool,
    /// Specific GLiNER NER model alias or catalog id to download into the standard Hugging Face cache
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ner_model: Option<String>,
}

fn extract_input_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "object",
        "required": ["kind"],
        "additionalProperties": false,
        "properties": {
            "kind": {
                "type": "string",
                "enum": ["bytes", "uri"],
                "description": "Input source kind."
            },
            "bytes": {
                "anyOf": [
                    { "type": "string", "contentEncoding": "base64" },
                    { "type": "array", "items": { "type": "integer", "minimum": 0, "maximum": 255 } }
                ],
                "description": "Raw bytes for kind=bytes, preferably as a base64 string."
            },
            "uri": {
                "type": "string",
                "description": "Local path, file:// URI, or HTTP(S) URL for kind=uri."
            },
            "mime_type": {
                "type": "string",
                "description": "Optional MIME type hint."
            },
            "filename": {
                "type": "string",
                "description": "Optional filename hint for bytes inputs."
            },
            "config": {
                "type": "object",
                "description": "Optional per-input extraction overrides."
            },
            "pdf_page_limit": {
                "type": "integer",
                "minimum": 1,
                "description": "Extract at most this many physical pages of this PDF input."
            },
            "use_layout_for_markdown": {
                "type": "boolean",
                "description": "Override native PDF layout for Markdown for this input. Omit to inherit the request setting."
            }
        }
    })
}

fn extract_inputs_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "array",
        "items": extract_input_schema(generator)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_params_defaults() {
        let json = r#"{"input": {"kind": "uri", "uri": "/test.pdf"}}"#;
        let params: ExtractParams = serde_json::from_str(json).unwrap();

        assert_eq!(params.input["uri"], "/test.pdf");
        assert_eq!(params.config, None);
    }

    #[test]
    fn test_extract_params_accepts_bytes_input() {
        let json = r#"{"input": {"kind": "bytes", "bytes": [72, 105], "mime_type": "text/plain"}}"#;
        let params: ExtractParams = serde_json::from_str(json).unwrap();

        assert_eq!(params.input["kind"], "bytes");
        assert_eq!(params.config, None);
    }

    #[test]
    fn test_extract_batch_params_defaults() {
        let json = r#"{"inputs": [{"kind": "uri", "uri": "/a.pdf"}, {"kind": "uri", "uri": "/b.pdf"}]}"#;
        let params: ExtractBatchParams = serde_json::from_str(json).unwrap();

        assert_eq!(params.inputs.len(), 2);
        assert_eq!(params.config, None);
    }

    #[test]
    fn test_detect_mime_type_params_defaults() {
        let json = r#"{"path": "/test.pdf"}"#;
        let params: DetectMimeTypeParams = serde_json::from_str(json).unwrap();

        assert_eq!(params.path, "/test.pdf");
        assert!(params.use_content);
    }

    #[test]
    fn test_detect_mime_type_params_use_content_false() {
        let json = r#"{"path": "/test.pdf", "use_content": false}"#;
        let params: DetectMimeTypeParams = serde_json::from_str(json).unwrap();

        assert!(!params.use_content);
    }

    #[test]
    fn test_extract_params_with_config() {
        let json = r#"{"input": {"kind": "uri", "uri": "/test.pdf"}, "config": {"use_cache": false}}"#;
        let params: ExtractParams = serde_json::from_str(json).unwrap();

        assert_eq!(params.input["uri"], "/test.pdf");
        assert!(params.config.is_some());
    }

    #[test]
    fn test_extract_params_serialization() {
        let params = ExtractParams {
            input: serde_json::json!({
                "kind": "uri",
                "uri": "/test.pdf",
                "mime_type": "application/pdf"
            }),
            config: Some(serde_json::json!({"use_cache": false})),
            pdf_password: None,
            response_format: None,
            max_output_chars: None,
        };

        let json = serde_json::to_string(&params).unwrap();
        let deserialized: ExtractParams = serde_json::from_str(&json).unwrap();

        assert_eq!(params.input, deserialized.input);
        assert_eq!(params.config, deserialized.config);
    }

    #[test]
    fn single_and_batch_schemas_declare_every_input_field() {
        // Every field set, so that serializing names them all.
        let every_field = crate::ExtractInput {
            kind: crate::ExtractInputKind::Uri,
            bytes: Some(vec![1].into()),
            uri: Some("a.pdf".to_string()),
            mime_type: Some("application/pdf".to_string()),
            filename: Some("a.pdf".to_string()),
            config: Some(Default::default()),
            use_layout_for_markdown: Some(true),
            pdf_page_limit: Some(1),
        };
        let mut fields: Vec<String> = serde_json::to_value(every_field)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        fields.sort();

        let single = serde_json::to_value(schemars::schema_for!(ExtractParams)).unwrap();
        let batch = serde_json::to_value(schemars::schema_for!(ExtractBatchParams)).unwrap();
        for schema in [&single["properties"]["input"], &batch["properties"]["inputs"]["items"]] {
            let mut declared: Vec<String> = schema["properties"].as_object().unwrap().keys().cloned().collect();
            declared.sort();
            assert_eq!(declared, fields);
        }
    }

    #[test]
    fn batch_schema_accepts_an_optional_boolean_layout_override() {
        let schema = serde_json::to_value(schemars::schema_for!(ExtractBatchParams)).unwrap();
        let item = &schema["properties"]["inputs"]["items"];
        assert_eq!(item["properties"]["use_layout_for_markdown"]["type"], "boolean");
        assert_eq!(item["required"], serde_json::json!(["kind"]));
    }

    #[test]
    fn single_and_batch_schemas_accept_base64_or_an_integer_array_as_bytes() {
        let single = serde_json::to_value(schemars::schema_for!(ExtractParams)).unwrap();
        let batch = serde_json::to_value(schemars::schema_for!(ExtractBatchParams)).unwrap();
        for item in [&single["properties"]["input"], &batch["properties"]["inputs"]["items"]] {
            let forms = &item["properties"]["bytes"]["anyOf"];
            assert_eq!(
                forms[0],
                serde_json::json!({"type": "string", "contentEncoding": "base64"})
            );
            assert_eq!(forms[1]["type"], "array");
        }
    }

    #[test]
    fn response_format_takes_only_the_lowercase_format_names() {
        let params = |format: &str| {
            serde_json::from_value::<ExtractParams>(serde_json::json!({
                "input": {"kind": "uri", "uri": "/test.pdf"},
                "response_format": format,
            }))
        };

        for format in ResponseFormat::ALL {
            let parsed = params(format.as_str()).expect("a known format");
            assert_eq!(parsed.response_format, Some(format));
        }
        assert!(params("xml").is_err());
        assert!(params("TOON").is_err());
    }

    #[test]
    fn single_and_batch_schemas_accept_a_pdf_page_limit() {
        let single = serde_json::to_value(schemars::schema_for!(ExtractParams)).unwrap();
        let batch = serde_json::to_value(schemars::schema_for!(ExtractBatchParams)).unwrap();
        for item in [&single["properties"]["input"], &batch["properties"]["inputs"]["items"]] {
            assert_eq!(item["properties"]["pdf_page_limit"]["type"], "integer");
            assert_eq!(item["properties"]["pdf_page_limit"]["minimum"], 1);
        }
    }

    #[test]
    fn test_extract_batch_params_serialization() {
        let params = ExtractBatchParams {
            inputs: vec![
                serde_json::json!({"kind": "uri", "uri": "/a.pdf"}),
                serde_json::json!({"kind": "uri", "uri": "/b.pdf"}),
            ],
            config: Some(serde_json::json!({"use_cache": true})),
            pdf_password: None,
            response_format: None,
            max_output_chars: None,
        };

        let json = serde_json::to_string(&params).unwrap();
        let deserialized: ExtractBatchParams = serde_json::from_str(&json).unwrap();

        assert_eq!(params.inputs, deserialized.inputs);
        assert_eq!(params.config, deserialized.config);
    }

    #[test]
    fn test_detect_mime_type_params_serialization() {
        let params = DetectMimeTypeParams {
            path: "/test.pdf".to_string(),
            use_content: false,
        };

        let json = serde_json::to_string(&params).unwrap();
        let deserialized: DetectMimeTypeParams = serde_json::from_str(&json).unwrap();

        assert_eq!(params.path, deserialized.path);
        assert_eq!(params.use_content, deserialized.use_content);
    }

    #[test]
    fn test_empty_params_schema_has_type_object() {
        let schema = schemars::schema_for!(EmptyParams);
        let json = serde_json::to_value(&schema).unwrap();
        assert_eq!(json["type"], "object");
    }

    #[test]
    fn test_empty_params_deserializes_from_empty_object() {
        let params: EmptyParams = serde_json::from_str("{}").unwrap();
        let _ = params;
    }

    #[test]
    fn test_cache_warm_params_defaults() {
        let json = r#"{}"#;
        let params: CacheWarmParams = serde_json::from_str(json).unwrap();
        assert!(!params.all_embeddings);
        assert!(params.embedding_model.is_none());
        assert!(!params.ner);
        assert!(!params.all_ner_models);
        assert!(params.ner_model.is_none());
        assert!(!params.all_reranker_models);
        assert!(params.reranker_model.is_none());
        assert!(!params.all_sparse_embedding_models);
        assert!(params.sparse_embedding_model.is_none());
        assert!(!params.all_late_interaction_models);
        assert!(params.late_interaction_model.is_none());
        assert!(!params.all_whisper_models);
        assert!(params.whisper_model.is_none());
    }

    #[test]
    fn test_cache_warm_params_with_values() {
        let json = r#"{
            "all_embeddings": true,
            "embedding_model": "balanced",
            "ner": true,
            "all_ner_models": true,
            "ner_model": "gliner_small-v2.5"
        }"#;
        let params: CacheWarmParams = serde_json::from_str(json).unwrap();
        assert!(params.all_embeddings);
        assert_eq!(params.embedding_model.as_deref(), Some("balanced"));
        assert!(params.ner);
        assert!(params.all_ner_models);
        assert_eq!(params.ner_model.as_deref(), Some("gliner_small-v2.5"));
    }

    #[test]
    fn should_read_the_retrieval_and_whisper_selections_of_a_warm_request() {
        let json = r#"{
            "all_reranker_models": true,
            "reranker_model": "balanced",
            "all_sparse_embedding_models": true,
            "sparse_embedding_model": "splade",
            "all_late_interaction_models": true,
            "late_interaction_model": "colbert",
            "all_whisper_models": true,
            "whisper_model": "tiny"
        }"#;
        let params: CacheWarmParams = serde_json::from_str(json).unwrap();
        assert!(params.all_reranker_models);
        assert_eq!(params.reranker_model.as_deref(), Some("balanced"));
        assert!(params.all_sparse_embedding_models);
        assert_eq!(params.sparse_embedding_model.as_deref(), Some("splade"));
        assert!(params.all_late_interaction_models);
        assert_eq!(params.late_interaction_model.as_deref(), Some("colbert"));
        assert!(params.all_whisper_models);
        assert_eq!(params.whisper_model.as_deref(), Some("tiny"));
    }
}
