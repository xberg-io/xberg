//! LLM-driven translation backend.
//!
//! For each text segment (whole content, formatted content, chunks) it renders the
//! instructions as a system message, sends the delimited segment as the user message and calls
//! `llm::text_completion::complete_text_with`. Empty segments are skipped so we do not
//! waste tokens on whitespace.

use crate::core::config::TranslationConfig;
use crate::error::{ClassifiedFailure, FailureKind};
use crate::types::translation::Translation;
use crate::types::{ExtractedDocument, LlmUsage};
use crate::utils::fence;

/// Default Jinja2 template for the system message of an LLM translation. Receives `target_lang`,
/// `source_lang` (may be `"auto"`) and `preserve_markup` variables.
pub const DEFAULT_TRANSLATION_TEMPLATE: &str = "\
You are a precise translation engine. Translate the text in the user message {% if source_lang and source_lang != 'auto' %}from {{ source_lang }} {% endif %}\
into {{ target_lang }}.

Rules:
- Preserve the original meaning exactly.
- Do not add commentary, explanations, or surrounding quotes.
{% if preserve_markup %}- Preserve Markdown formatting (headings, lists, emphasis, links, code blocks) and HTML tags exactly as they appear.\
{% else %}- Return plain text only.{% endif %}
- If the text is already in {{ target_lang }}, return it unchanged.
- If the text is empty, return an empty string.";

/// The system and user messages for a single text segment.
fn render_prompt(config: &TranslationConfig, text: &str, preserve_markup: bool) -> crate::Result<(String, String)> {
    let ctx = minijinja::context! {
        target_lang => &config.target_lang,
        source_lang => config.source_lang.as_deref().unwrap_or("auto"),
        preserve_markup => preserve_markup,
    };
    let system = crate::llm::prompts::render_template(DEFAULT_TRANSLATION_TEMPLATE, &ctx)?;
    Ok((fence::instructions(&system), fence::fenced("TEXT", text)))
}

/// Split `text` into pieces of at most `max_chars` characters whose concatenation is `text`.
///
/// Each cut falls after the last blank line that fits, else after the last line break, else after
/// the last whitespace, else between two characters.
pub(super) fn windows(text: &str, max_chars: usize) -> Vec<&str> {
    let mut windows = Vec::new();
    let mut rest = text;
    while let Some((limit, _)) = rest.char_indices().nth(max_chars.max(1)) {
        let head = &rest[..limit];
        let after_blank_line = ["\n\n", "\n\r\n"]
            .iter()
            .filter_map(|separator| head.rfind(separator).map(|at| at + separator.len()))
            .max();
        let cut = after_blank_line
            .or_else(|| head.rfind('\n').map(|at| at + 1))
            .or_else(|| {
                head.char_indices()
                    .rfind(|(_, character)| character.is_whitespace())
                    .map(|(at, character)| at + character.len_utf8())
            })
            .unwrap_or(limit);
        let (window, tail) = rest.split_at(cut);
        windows.push(window);
        rest = tail;
    }
    windows.push(rest);
    windows
}

/// Translate a single segment, collecting any usage entry produced.
///
/// A segment longer than `config.max_segment_chars` is sent in [`windows`], and the whitespace
/// around each window is kept as it was.
///
/// `pub(super)` so the sibling [`super::fields`] module — which translates
/// every secondary text field (tables, pages, metadata, elements, document
/// structure) — can reuse it for fields that are naturally singular (page
/// content, table markdown) rather than duplicating this logic.
pub(super) async fn translate_segment(
    config: &TranslationConfig,
    text: &str,
    preserve_markup: bool,
    source_label: &str,
    usages: &mut Vec<LlmUsage>,
) -> crate::Result<String> {
    if text.trim().is_empty() {
        return Ok(text.to_string());
    }
    let windows = windows(text, config.max_segment_chars);
    if windows.len() == 1 {
        return translate_window(config, text, preserve_markup, source_label, usages).await;
    }
    let mut translated = String::with_capacity(text.len());
    for window in windows {
        let core = window.trim();
        if core.is_empty() {
            translated.push_str(window);
            continue;
        }
        translated.push_str(&window[..window.len() - window.trim_start().len()]);
        translated.push_str(&translate_window(config, core, preserve_markup, source_label, usages).await?);
        translated.push_str(&window[window.trim_end().len()..]);
    }
    Ok(translated)
}

/// Translate text that fits in one request.
async fn translate_window(
    config: &TranslationConfig,
    text: &str,
    preserve_markup: bool,
    source_label: &str,
    usages: &mut Vec<LlmUsage>,
) -> crate::Result<String> {
    let (system, user) = render_prompt(config, text, preserve_markup)?;
    let completion =
        crate::llm::text_completion::complete_text_with(&config.llm, Some(&system), &user, source_label).await?;
    if let Some(usage) = completion.usage {
        usages.push(usage);
    }
    if completion.truncated {
        // The usage is already collected, so the error does not carry it a second time.
        let message = format!(
            "LLM translation was cut off at the token limit ({source_label}, model={})",
            config.llm.model
        );
        let cause = ClassifiedFailure::new(FailureKind::Decode, message.clone(), None);
        return Err(crate::XbergError::parsing_with_source(message, cause));
    }
    Ok(completion.text)
}

/// Translate the extraction result in place.
///
/// Populates `result.translation` with the translated `content`, optionally the
/// translated `formatted_content` (when `preserve_markup = true`), and rewrites
/// every chunk's `content` field. It also rewrites every other text-bearing
/// field — tables, pages, metadata, semantic elements, and the structured
/// document tree — via [`super::fields::translate_secondary_fields`]
/// (xberg-io/xberg#254). Every LLM call's usage is appended to
/// `result.llm_usage`.
///
/// # Errors
///
/// Returns the first error of the configuration or of an LLM call, an answer cut off at the token
/// limit included. The document then keeps its
/// untranslated text, and `result.llm_usage` still records the calls already made.
pub async fn translate_result(result: &mut ExtractedDocument, config: &TranslationConfig) -> crate::Result<()> {
    if config.target_lang.trim().is_empty() {
        return Err(crate::XbergError::validation(
            "TranslationConfig.target_lang must not be empty",
        ));
    }
    if config.max_segment_chars == 0 {
        return Err(crate::XbergError::validation(
            "TranslationConfig.max_segment_chars must be greater than zero",
        ));
    }

    let mut usages: Vec<LlmUsage> = Vec::new();
    // Fields are rewritten one call at a time, so a copy keeps a failure from leaving the
    // document partly translated.
    let mut working = result.clone();
    if let Err(error) = translate_document(&mut working, config, &mut usages).await {
        crate::llm::usage::record_failed_stage(result, usages, &error);
        return Err(error);
    }
    *result = working;

    if !usages.is_empty() {
        result.llm_usage.get_or_insert_with(Vec::new).extend(usages);
    }

    Ok(())
}

/// [`translate_result`] on a document that may be left partly translated on error.
async fn translate_document(
    result: &mut ExtractedDocument,
    config: &TranslationConfig,
    usages: &mut Vec<LlmUsage>,
) -> crate::Result<()> {
    let translated_content = translate_segment(config, &result.content, false, "translation_content", usages).await?;

    let translated_formatted = if config.preserve_markup
        && let Some(formatted) = result.formatted_content.as_deref()
        && !formatted.trim().is_empty()
    {
        Some(translate_segment(config, formatted, true, "translation_formatted", usages).await?)
    } else {
        None
    };

    if let Some(chunks) = result.chunks.as_mut() {
        for chunk in chunks.iter_mut() {
            let translated = translate_segment(config, &chunk.content, false, "translation_chunk", usages).await?;
            chunk.content = translated;
        }
    }

    super::fields::translate_secondary_fields(result, config, usages).await?;

    result.translation = Some(Translation {
        target_lang: config.target_lang.clone(),
        source_lang: config.source_lang.clone(),
        content: translated_content,
        formatted_content: translated_formatted,
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::LlmConfig;

    fn cfg() -> TranslationConfig {
        TranslationConfig {
            max_segment_chars: 16_000,
            target_lang: "de".to_string(),
            source_lang: None,
            preserve_markup: false,
            llm: LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            },
        }
    }

    /// Content goes out as a text completion and table cells as a JSON-schema batch.
    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn translation_requests_use_the_operation_client() {
        use crate::llm::transport::scoped;
        use crate::llm::transport::test_client::{RecordingClient, provider};

        let client = RecordingClient::new("[\"Zelle\"]");
        let (_server, llm) = provider("unused", 0).await;
        let config = TranslationConfig { llm, ..cfg() };
        let mut result = ExtractedDocument {
            content: "cell".to_string(),
            tables: vec![std::sync::Arc::new(crate::types::Table {
                cells: vec![vec!["cell".to_string()]],
                ..Default::default()
            })],
            ..Default::default()
        };

        scoped(client.slot(), translate_result(&mut result, &config))
            .await
            .expect("translation succeeds");

        assert_eq!(client.sources(), ["translation_content", "translation_table_cells"]);
        assert_eq!(result.tables[0].cells[0][0], "Zelle");
    }

    #[test]
    fn render_prompt_includes_target_lang() {
        let (system, user) = render_prompt(&cfg(), "Hello world", false).unwrap();
        assert!(system.contains("into de."));
        assert!(!system.contains("Hello world"));
        assert!(user.contains("Hello world"));
    }

    #[test]
    fn render_prompt_includes_source_lang_when_set() {
        let mut c = cfg();
        c.source_lang = Some("en".to_string());
        let (system, _) = render_prompt(&c, "Hello", false).unwrap();
        assert!(system.contains("from en"));
    }

    #[test]
    fn render_prompt_preserves_markup_clause_when_enabled() {
        let (system, _) = render_prompt(&cfg(), "**hi**", true).unwrap();
        assert!(system.contains("Markdown"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn a_failed_call_keeps_usage_and_leaves_the_document_untranslated() {
        let (_server, llm) = crate::llm::transport::test_client::failing_after("Hallo", 2).await;
        let config = TranslationConfig { llm, ..cfg() };
        let chunk = |content: &str| {
            serde_json::from_value::<crate::types::Chunk>(serde_json::json!({
                "content": content,
                "metadata": {"byte_start": 0, "byte_end": content.len(), "chunk_index": 0, "total_chunks": 2}
            }))
            .expect("chunk fixture")
        };
        let mut result = ExtractedDocument {
            content: "body".to_string(),
            chunks: Some(vec![chunk("first"), chunk("second")]),
            ..Default::default()
        };

        translate_result(&mut result, &config)
            .await
            .expect_err("the third request fails");

        assert_eq!(result.content, "body");
        let chunks: Vec<&str> = result
            .chunks
            .iter()
            .flatten()
            .map(|chunk| chunk.content.as_str())
            .collect();
        assert_eq!(chunks, ["first", "second"]);
        assert!(result.translation.is_none());
        let sources: Vec<String> = result
            .llm_usage
            .expect("two calls were billed")
            .into_iter()
            .map(|usage| usage.source)
            .collect();
        assert_eq!(sources, ["translation_content", "translation_chunk"]);
    }

    #[test]
    fn windows_cut_at_the_best_boundary_and_lose_nothing() {
        for (text, max_chars, expected) in [
            ("one two", 7, vec!["one two"]),
            ("ab\n\ncd\nef", 7, vec!["ab\n\n", "cd\nef"]),
            ("ab\ncd ef", 7, vec!["ab\n", "cd ef"]),
            ("abc def ghi", 6, vec!["abc ", "def ", "ghi"]),
            ("abcdefgh", 3, vec!["abc", "def", "gh"]),
            ("äöüßé", 2, vec!["äö", "üß", "é"]),
            ("", 3, vec![""]),
        ] {
            let pieces = windows(text, max_chars);
            assert_eq!(pieces, expected, "{text:?}");
            assert_eq!(pieces.concat(), text);
            assert!(pieces.iter().all(|piece| piece.chars().count() <= max_chars));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn long_content_is_translated_in_windows_that_keep_the_blank_lines() {
        use crate::llm::transport::scoped;
        use crate::llm::transport::test_client::RecordingClient;

        let client = RecordingClient::new("x");
        let config = TranslationConfig {
            max_segment_chars: 10,
            ..cfg()
        };
        let mut result = ExtractedDocument {
            content: "first one\n\n\nsecond\n\nthird\n".to_string(),
            ..Default::default()
        };

        scoped(client.slot(), translate_result(&mut result, &config))
            .await
            .expect("translation succeeds");

        assert_eq!(client.sources().len(), 3);
        assert_eq!(result.translation.expect("translation").content, "x\n\n\nx\n\nx\n");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn a_truncated_answer_is_an_error_that_changes_nothing() {
        use crate::llm::transport::scoped;
        use crate::llm::transport::test_client::RecordingClient;

        let billed = LlmUsage {
            source: "translation_content".to_string(),
            total_tokens: Some(5),
            ..Default::default()
        };
        let client = RecordingClient::stopping("Halb", "length", Some(billed));
        let mut result = ExtractedDocument {
            content: "body".to_string(),
            tables: vec![std::sync::Arc::new(crate::types::Table {
                cells: vec![vec!["cell".to_string()]],
                ..Default::default()
            })],
            ..Default::default()
        };

        let error = scoped(client.slot(), translate_result(&mut result, &cfg()))
            .await
            .expect_err("the answer was cut off");

        assert_eq!(
            error.to_string(),
            "Parsing error: LLM translation was cut off at the token limit (translation_content, \
             model=openai/gpt-4o-mini)"
        );
        assert_eq!(result.content, "body");
        assert_eq!(result.tables[0].cells[0][0], "cell");
        assert!(result.translation.is_none());
        assert_eq!(result.llm_usage.expect("the cut call was billed").len(), 1);
    }

    /// Regression test for xberg-io/xberg#254: `translate_result` used to
    /// rewrite only `content`, `formatted_content`, and chunk content,
    /// leaving every other text-bearing field (tables, pages, metadata, the
    /// structured document tree) in the source language. This drives
    /// `translate_result` end-to-end against a table cell — a field
    /// `translate_result` never touched before the fix — through a local
    /// loopback HTTP stub (no real network call), and asserts both the exact
    /// translated value and that exactly one LLM call was made for the one
    /// non-empty secondary field present, which is the call-volume contract
    /// documented in `super::fields`.
    #[cfg(feature = "api")]
    #[tokio::test]
    async fn translate_result_translates_table_cells_via_secondary_fields() {
        use crate::types::Table;
        use std::sync::atomic::Ordering;

        let (config, call_count) = stub_translation_config("[\"CELDA TRADUCIDA\"]").await;

        // `content` is left empty so the only field this document has to
        // translate is the single table cell — isolating the assertion to
        // the field `translate_result` used to skip.
        let mut result = ExtractedDocument {
            content: String::new(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            tables: vec![std::sync::Arc::new(Table {
                cells: vec![vec!["hola".to_string()]],
                ..Table::default()
            })],
            ..Default::default()
        };

        translate_result(&mut result, &config).await.unwrap();

        assert_eq!(result.tables[0].cells[0][0], "CELDA TRADUCIDA");
        assert_eq!(
            call_count.load(Ordering::SeqCst),
            1,
            "expected exactly one batched LLM call for the one non-empty table cell, not one call per field"
        );
    }

    /// `content` and the page `content` are empty, so the kept text layer is the only text the
    /// document has to translate.
    #[cfg(feature = "api")]
    #[tokio::test]
    async fn translate_result_translates_the_kept_text_layer_of_a_page() {
        use std::sync::atomic::Ordering;

        let (config, call_count) = stub_translation_config("[\"CAPA DE TEXTO\"]").await;

        let mut result = ExtractedDocument {
            content: String::new(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            pages: Some(vec![crate::types::PageContent {
                page_number: 1,
                content: String::new(),
                tables: Vec::new(),
                image_indices: Vec::new(),
                image_preprocessing: None,
                hierarchy: None,
                is_blank: None,
                layout_regions: Vec::new(),
                speaker_notes: None,
                section_name: None,
                sheet_name: None,
                ocr_confidence: None,
                native_content: Some("text layer".to_string()),
                geometry: None,
                viewports: Vec::new(),
            }]),
            ..Default::default()
        };

        translate_result(&mut result, &config).await.unwrap();

        let page = &result.pages.as_ref().expect("the page is kept")[0];
        assert_eq!(page.native_content.as_deref(), Some("CAPA DE TEXTO"));
        assert_eq!(
            call_count.load(Ordering::SeqCst),
            1,
            "the kept text layer is the only text, so the stub must receive one call"
        );
    }

    /// A translation config whose LLM is a local loopback HTTP stub that answers every call
    /// with `reply`, and the count of the calls the stub received.
    #[cfg(feature = "api")]
    async fn stub_translation_config(
        reply: &'static str,
    ) -> (TranslationConfig, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let call_count = Arc::new(AtomicUsize::new(0));
        let call_count_handler = call_count.clone();

        let app = axum::Router::new().fallback(axum::routing::post(move || {
            let call_count = call_count_handler.clone();
            async move {
                call_count.fetch_add(1, Ordering::SeqCst);
                axum::response::Json(serde_json::json!({
                    "id": "test",
                    "object": "chat.completion",
                    "created": 0,
                    "model": "test",
                    "choices": [{
                        "index": 0,
                        "message": { "role": "assistant", "content": reply },
                        "finish_reason": "stop"
                    }]
                }))
            }
        }));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let config = TranslationConfig {
            max_segment_chars: 16_000,
            target_lang: "es".to_string(),
            source_lang: None,
            preserve_markup: false,
            llm: LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                api_key: Some("test-key".to_string()),
                base_url: Some(format!("http://{addr}/v1/")),
                ..Default::default()
            },
        };
        (config, call_count)
    }
}
