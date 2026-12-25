//! MCP prompt definitions for guided document extraction workflows.
//!
//! Three prompts are provided:
//!
//! - `extract_document` — generate a Xberg extraction call for a document path
//! - `extract_with_ocr` — extraction with specific OCR language configuration
//! - `semantic_search` — semantic search with embeddings and chunking

use super::params::ResponseFormat;
use crate::core::config::ChunkerType;
use rmcp::{
    ErrorData,
    handler::server::router::prompt::{PromptRoute, PromptRouter},
    model::{GetPromptResponse, GetPromptResult, Prompt, PromptArgument, PromptMessage, Role},
};
use serde_json::{Map, Value, json};

/// Build and return a configured [`PromptRouter`] containing all three guided-workflow prompts.
pub fn build_prompt_router<S>() -> PromptRouter<S>
where
    S: Send + Sync + 'static,
{
    let mut router = PromptRouter::new();

    router.add_route(extract_document_route());
    router.add_route(extract_with_ocr_route());
    router.add_route(semantic_search_route());

    router
}

/// A string argument of a prompt request.
fn argument<'a>(arguments: Option<&'a Map<String, Value>>, name: &str) -> Option<&'a str> {
    arguments?.get(name)?.as_str()
}

/// The single user message of a prompt.
fn user_message(text: Result<String, ErrorData>) -> Result<GetPromptResponse, ErrorData> {
    text.map(|text| GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)]).into())
}

/// The `input` object of an `extract` call for `path`.
fn uri_input(path: &str) -> Value {
    json!({"kind": "uri", "uri": path})
}

/// Route for the `extract_document` prompt: a Xberg extraction call for a document path.
fn extract_document_route<S>() -> PromptRoute<S>
where
    S: Send + Sync + 'static,
{
    PromptRoute::new_dyn(
        Prompt::new(
            "extract_document",
            Some("Generate a Xberg extraction call for a document"),
            Some(vec![
                PromptArgument::new("path")
                    .with_description("Path to the document file")
                    .with_required(true),
                PromptArgument::new("output_format")
                    .with_description("Output format: 'json' (default) or 'toon'")
                    .with_required(false),
            ]),
        ),
        |context| {
            Box::pin(async move {
                let arguments = context.arguments.as_ref();
                let path = argument(arguments, "path").unwrap_or("<path>");
                user_message(extract_document_text(path, argument(arguments, "output_format")))
            })
        },
    )
}

/// The `extract_document` message.
fn extract_document_text(path: &str, output_format: Option<&str>) -> Result<String, ErrorData> {
    let format = match output_format {
        Some(name) => serde_json::from_value::<ResponseFormat>(Value::from(name))
            .map_err(|_| ErrorData::invalid_params("output_format must be 'json' or 'toon'", None))?,
        None => ResponseFormat::Json,
    };
    let format = format.as_str();
    let input = uri_input(path);
    Ok(format!(
        "Extract text and metadata from the document at: {path}\n\
         Output format: {format}\n\
         Use the extract tool with input={input} and response_format=\"{format}\"."
    ))
}

/// Route for the `extract_with_ocr` prompt: extraction with explicit OCR language configuration.
fn extract_with_ocr_route<S>() -> PromptRoute<S>
where
    S: Send + Sync + 'static,
{
    PromptRoute::new_dyn(
        Prompt::new(
            "extract_with_ocr",
            Some("Extract a document with explicit OCR language configuration"),
            Some(vec![
                PromptArgument::new("path")
                    .with_description("Path to the document or image file")
                    .with_required(true),
                PromptArgument::new("languages")
                    .with_description("Comma-separated ISO 639 language codes for OCR (e.g. 'eng,deu')")
                    .with_required(false),
                PromptArgument::new("force_ocr")
                    .with_description("Set to 'true' to force OCR even when native text is available")
                    .with_required(false),
            ]),
        ),
        |context| {
            Box::pin(async move {
                let arguments = context.arguments.as_ref();
                let path = argument(arguments, "path").unwrap_or("<path>");
                let languages = argument(arguments, "languages").unwrap_or("eng");
                let force_ocr = argument(arguments, "force_ocr").is_some_and(|s| s.eq_ignore_ascii_case("true"));
                user_message(Ok(extract_with_ocr_text(path, languages, force_ocr)))
            })
        },
    )
}

/// The `extract_with_ocr` message, with a config the `extract` tool accepts.
fn extract_with_ocr_text(path: &str, languages: &str, force_ocr: bool) -> String {
    let mut codes: Vec<&str> = languages
        .split(',')
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .collect();
    if codes.is_empty() {
        codes.push("eng");
    }
    let mode = if force_ocr { "force" } else { "auto" };
    let input = uri_input(path);
    let config = json!({"ocr_mode": {"mode": mode}, "ocr": {"language": codes}});
    let codes = codes.join(",");
    format!(
        "Extract content from {path} using OCR.\n\
         Use the extract tool with:\n\
         - input={input}\n\
         - config={config}\n\
         OCR languages: {codes}"
    )
}

/// Route for the `semantic_search` prompt: preparing a document for semantic search.
fn semantic_search_route<S>() -> PromptRoute<S>
where
    S: Send + Sync + 'static,
{
    PromptRoute::new_dyn(
        Prompt::new(
            "semantic_search",
            Some("Prepare a document for semantic search through unified extraction"),
            Some(vec![
                PromptArgument::new("path")
                    .with_description("Path to the document to index")
                    .with_required(true),
                PromptArgument::new("preset")
                    .with_description(
                        "Embedding preset name, such as 'fast', 'balanced' or 'quality' (default: the configured model)",
                    )
                    .with_required(false),
                PromptArgument::new("chunker_type")
                    .with_description("Chunker strategy: 'text' (default), 'markdown', 'yaml', or 'semantic'")
                    .with_required(false),
                PromptArgument::new("max_size")
                    .with_description("Maximum characters per chunk (default: 2000)")
                    .with_required(false),
            ]),
        ),
        |context| {
            Box::pin(async move {
                let arguments = context.arguments.as_ref();
                let path = argument(arguments, "path").unwrap_or("<path>");
                user_message(semantic_search_text(
                    path,
                    argument(arguments, "preset"),
                    argument(arguments, "chunker_type"),
                    argument(arguments, "max_size"),
                ))
            })
        },
    )
}

/// The `semantic_search` message. Without a preset the embedding block is left empty, so the
/// tool applies the configured model.
fn semantic_search_text(
    path: &str,
    preset: Option<&str>,
    chunker_type: Option<&str>,
    max_size: Option<&str>,
) -> Result<String, ErrorData> {
    let max_size = match max_size {
        Some(value) => value
            .trim()
            .parse::<usize>()
            .map_err(|_| ErrorData::invalid_params("max_size must be a whole number", None))?,
        None => 2000,
    };
    let chunker_type = match chunker_type {
        Some(name) => serde_json::from_value::<ChunkerType>(Value::from(name)).map_err(|_| {
            ErrorData::invalid_params("chunker_type must be 'text', 'markdown', 'yaml' or 'semantic'", None)
        })?,
        None => ChunkerType::Text,
    };
    let embedding = match preset {
        Some(name) => json!({"model": {"type": "preset", "name": name}}),
        None => json!({}),
    };
    let input = uri_input(path);
    let config = json!({"chunking": {
        "chunker_type": chunker_type,
        "max_size": max_size,
        "embedding": embedding,
    }});
    Ok(format!(
        "Index {path} for semantic search:\n\
         1. Call extract with input={input}.\n\
         2. Pass config={config}.\n\
         3. Store the chunks of each entry in results, and their embeddings, in your vector store."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_prompt_router_has_expected_prompts() {
        let router = build_prompt_router::<()>();
        assert!(
            router.has_route("extract_document"),
            "extract_document should be registered"
        );
        assert!(
            router.has_route("extract_with_ocr"),
            "extract_with_ocr should be registered"
        );
        assert!(
            router.has_route("semantic_search"),
            "semantic_search should be registered"
        );
    }

    #[test]
    fn test_list_all_returns_three_prompts() {
        let router = build_prompt_router::<()>();
        let prompts = router.list_all();
        assert_eq!(prompts.len(), 3, "Expected exactly 3 prompts");
    }

    #[test]
    fn test_prompts_have_descriptions() {
        let router = build_prompt_router::<()>();
        for prompt in router.list_all() {
            assert!(
                prompt.description.is_some(),
                "Prompt '{}' should have a description",
                prompt.name
            );
        }
    }

    #[test]
    fn test_extract_document_has_required_path_argument() {
        let router = build_prompt_router::<()>();
        let prompt = router
            .list_all()
            .into_iter()
            .find(|p| p.name == "extract_document")
            .unwrap();
        let args = prompt.arguments.expect("extract_document should have arguments");
        let path_arg = args.iter().find(|a| a.name == "path").expect("path argument missing");
        assert_eq!(path_arg.required, Some(true), "path argument should be required");
    }

    #[test]
    fn test_extract_with_ocr_has_required_path_argument() {
        let router = build_prompt_router::<()>();
        let prompt = router
            .list_all()
            .into_iter()
            .find(|p| p.name == "extract_with_ocr")
            .unwrap();
        let args = prompt.arguments.expect("extract_with_ocr should have arguments");
        let path_arg = args.iter().find(|a| a.name == "path").expect("path argument missing");
        assert_eq!(path_arg.required, Some(true));
    }

    #[test]
    fn extract_with_ocr_names_a_config_the_tool_accepts() {
        for (force_ocr, expected) in [(true, crate::OcrMode::Force), (false, crate::OcrMode::Auto)] {
            let text = extract_with_ocr_text("scan.pdf", "eng,deu", force_ocr);
            let config = text
                .lines()
                .find_map(|line| line.strip_prefix("- config="))
                .expect("the prompt names a config");
            let config = super::super::format::build_config(
                &crate::ExtractionConfig::default(),
                Some(serde_json::from_str(config).expect("the config is JSON")),
            )
            .expect("the extract tool accepts the config");

            assert_eq!(config.ocr_mode, expected);
            assert_eq!(config.ocr.expect("an ocr block").language, ["eng", "deu"]);
        }
    }

    /// The JSON value that follows `name=` in a prompt message.
    fn embedded_json(text: &str, name: &str) -> Value {
        let (_, rest) = text
            .split_once(&format!("{name}="))
            .expect("the prompt names the value");
        serde_json::Deserializer::from_str(rest)
            .into_iter::<Value>()
            .next()
            .expect("a value follows")
            .expect("the value is JSON")
    }

    #[test]
    fn every_prompt_quotes_the_path_as_a_json_string() {
        let path = r#"C:\a "b".pdf"#;

        for text in [
            extract_document_text(path, None).expect("valid arguments"),
            extract_with_ocr_text(path, "eng", false),
            semantic_search_text(path, None, None, None).expect("valid arguments"),
        ] {
            assert_eq!(
                embedded_json(&text, "input"),
                json!({"kind": "uri", "uri": path}),
                "{text}"
            );
        }
    }

    #[test]
    fn extract_with_ocr_trims_language_codes_and_drops_empty_ones() {
        let text = extract_with_ocr_text("scan.pdf", " eng, deu,,", false);
        assert_eq!(embedded_json(&text, "config")["ocr"]["language"], json!(["eng", "deu"]));

        let text = extract_with_ocr_text("scan.pdf", " , ", false);
        assert_eq!(embedded_json(&text, "config")["ocr"]["language"], json!(["eng"]));
    }

    #[test]
    fn semantic_search_names_a_config_the_tool_accepts() {
        for (preset, expected) in [(None, "gte-modernbert-base"), (Some("fast"), "fast")] {
            let text = semantic_search_text("a.pdf", preset, Some("markdown"), Some("500")).expect("valid arguments");

            let config = super::super::format::build_config(
                &crate::ExtractionConfig::default(),
                Some(embedded_json(&text, "config")),
            )
            .expect("the extract tool accepts the config");

            let chunking = config.chunking.expect("a chunking block");
            assert_eq!(chunking.max_size, 500);
            assert_eq!(chunking.chunker_type, crate::ChunkerType::Markdown);
            match chunking.embedding.expect("an embedding block").model {
                crate::EmbeddingModelType::Preset { name } => assert_eq!(name, expected),
                other => panic!("expected a preset, got {other:?}"),
            }
        }
    }

    #[test]
    fn prompts_reject_arguments_the_tool_would_not_accept() {
        let error = extract_document_text("a.pdf", Some("xml")).unwrap_err();
        assert_eq!(error.message, "output_format must be 'json' or 'toon'");

        let error = semantic_search_text("a.pdf", None, None, Some("many")).unwrap_err();
        assert_eq!(error.message, "max_size must be a whole number");

        let error = semantic_search_text("a.pdf", None, Some("paragraph"), None).unwrap_err();
        assert_eq!(
            error.message,
            "chunker_type must be 'text', 'markdown', 'yaml' or 'semantic'"
        );
    }

    #[test]
    fn test_semantic_search_has_required_path_argument() {
        let router = build_prompt_router::<()>();
        let prompt = router
            .list_all()
            .into_iter()
            .find(|p| p.name == "semantic_search")
            .unwrap();
        let args = prompt.arguments.expect("semantic_search should have arguments");
        let path_arg = args.iter().find(|a| a.name == "path").expect("path argument missing");
        assert_eq!(path_arg.required, Some(true));
    }

    #[test]
    fn test_prompts_list_is_sorted() {
        let router = build_prompt_router::<()>();
        let prompts = router.list_all();
        let names: Vec<&str> = prompts.iter().map(|p| p.name.as_str()).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted, "list_all should return prompts in sorted order");
    }
}
