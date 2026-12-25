//! Xberg MCP server implementation.
//!
//! This module provides the main MCP server struct and startup functions.

use super::roots::{OUTSIDE_ROOTS, Roots};
use crate::ExtractionConfig;
use crate::core::mcp_config::McpConfig;
use crate::service::remote::{self, RemotePolicy};
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{
        prompt::PromptContext,
        router::{prompt::PromptRouter, tool::ToolRouter},
        tool::ToolCallContext,
        wrapper::Parameters,
    },
    model::*,
    task_manager::{TaskExit, TaskManager, TaskOptions},
    tool, tool_handler, tool_router,
    transport::stdio,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Tool names materialized as SEP-2663 tasks (`tasks/get`, `tasks/update`,
/// `tasks/cancel`) when the calling client declares the tasks extension
/// capability. These are the operations whose latency (large documents,
/// batches of inputs, or multi-gigabyte model downloads) benefits from
/// asynchronous polling instead of holding the `tools/call` request open
/// for the duration of the work. All other tools stay synchronous.
const TASK_ELIGIBLE_TOOLS: &[&str] = &["extract", "extract_batch", "cache_warm"];

/// Task TTL for `extract`/`extract_batch`: generous headroom above the
/// documented OCR performance targets (<2s single page, <10s 10-page
/// document) to cover pathological large or heavily-scanned documents.
const EXTRACTION_TASK_TTL_MS: u64 = 15 * 60 * 1000;

/// Task TTL for `cache_warm`: model downloads run over the network against
/// third-party hosts and can legitimately take longer than extraction.
const CACHE_WARM_TASK_TTL_MS: u64 = 30 * 60 * 1000;

/// Characters of extracted output one tool call returns unless it asks for another number.
const DEFAULT_MAX_OUTPUT_CHARS: usize = 100_000;

/// Most characters of extracted output one tool call may ask for.
const MAX_OUTPUT_CHARS_LIMIT: usize = 1_000_000;

/// Fields of one result that `structured_content` repeats from the text block. The list admits
/// fields rather than excluding them, so a new document field is not sent twice by default.
const STRUCTURED_RESULT_FIELDS: &[&str] = &[
    "mime_type",
    "metadata",
    "extraction_method",
    "counts",
    "detected_languages",
    "detected_language_confidences",
    "pdf_page_coordinate_frames",
    "ocr_page_coordinate_frames",
    "quality_score",
    "processing_warnings",
    "llm_usage",
    "extraction_confidence",
    "ocr_page_failures",
];

/// Tools that read a path the caller names, so need the client's roots.
const PATH_TOOLS: &[&str] = &["extract", "extract_batch", "detect_mime_type"];

/// Tools that change the cache, so need the admin token over HTTP.
const ADMIN_TOOLS: &[&str] = &["cache_clear", "cache_warm"];

/// The error of an HTTP call of one of [`ADMIN_TOOLS`] without the admin token.
const ADMIN_TOKEN_REQUIRED: &str = "admin token required";

/// The error of a tool call that found no free slot before its deadline, or too many calls
/// already waiting for one.
const SERVER_BUSY: &str = "server is busy; try again later";

/// `extract`, `extract_batch` and `cache_warm` calls that may wait or run per tool slot. A waiting
/// call keeps its arguments, so the number of waiting calls is bounded too.
#[cfg(feature = "mcp-http")]
const CALLS_PER_TOOL_SLOT: usize = 2;

/// A call's place among the waiting and running calls, held until its work stops.
type CallPermit = std::sync::Arc<OwnedSemaphorePermit>;

/// How long a stdio client has to answer `roots/list`.
const CLIENT_ROOTS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

const LOCAL_URI_INPUTS_DISABLED: &str = "Local path and file:// URI inputs are disabled on the MCP HTTP transport. \
     Set XBERG_MCP_ALLOW_LOCAL_URI_INPUTS=1 to enable server-side local file access.";

#[cfg(any(
    test,
    paddle_ocr,
    feature = "layout-detection",
    feature = "embeddings",
    feature = "ner-onnx"
))]
#[allow(dead_code)] // Individual dispositions are feature-dependent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CacheWarmDisposition {
    AvailabilityConfirmed,
    Downloaded,
    AlreadyCached,
}

#[cfg(any(
    test,
    paddle_ocr,
    feature = "layout-detection",
    feature = "embeddings",
    feature = "ner-onnx"
))]
fn record_warmed_model(
    available: &mut Vec<String>,
    downloaded: &mut Vec<String>,
    already_cached: &mut Vec<String>,
    label: String,
    disposition: CacheWarmDisposition,
) {
    available.push(label.clone());
    match disposition {
        CacheWarmDisposition::AvailabilityConfirmed => {}
        CacheWarmDisposition::Downloaded => downloaded.push(label),
        CacheWarmDisposition::AlreadyCached => already_cached.push(label),
    }
}

#[cfg(feature = "mcp-http")]
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};

/// Xberg MCP server.
///
/// Provides document extraction capabilities via MCP tools.
///
/// The server loads a default extraction configuration from xberg.toml/yaml/json
/// via discovery. Per-request OCR settings override the defaults.
#[cfg_attr(alef, alef(skip))]
pub struct XbergMcp {
    tool_router: ToolRouter<XbergMcp>,
    /// Prompt router for the three guided-workflow prompts.
    prompt_router: PromptRouter<XbergMcp>,
    /// Default extraction configuration loaded from config file via discovery
    default_config: std::sync::Arc<ExtractionConfig>,
    /// SEP-2663 task store for tools in [`TASK_ELIGIBLE_TOOLS`]. Cheaply
    /// cloneable; all clones of an `XbergMcp` share the same task state.
    tasks: TaskManager,
    /// Whether the server answers over HTTP, where callers are remote, rather than over stdio,
    /// where the caller is the operator's own process.
    http_transport: bool,
    /// Whether a remote caller's added or changed LLM stage may run; set over HTTP from
    /// `XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS`.
    allow_caller_llm_env_credentials: bool,
    /// Whether tools may read server-local paths and `file://` URIs: always on stdio, on the
    /// HTTP transport only when the operator sets `XBERG_MCP_ALLOW_LOCAL_URI_INPUTS`.
    allow_local_paths: bool,
    /// Directories that local paths and `file://` URIs must resolve inside.
    roots: Roots,
    /// Most inputs one `extract_batch` call may carry (`XBERG_MAX_INPUTS_PER_REQUEST`); `None`
    /// is unlimited. Read when the server is built, matching the API router.
    max_inputs: Option<usize>,
    /// Slots for running tools, shared by every HTTP session; `None` on stdio and when
    /// `XBERG_MAX_CONCURRENT_REQUESTS` is `0`.
    tool_slots: Option<std::sync::Arc<Semaphore>>,
    /// Places for calls waiting for or holding a tool slot, shared like `tool_slots`.
    call_slots: Option<std::sync::Arc<Semaphore>>,
    /// The place a task-mode call took before its task was spawned.
    admitted: Option<CallPermit>,
    /// The tool slot of a `cache_warm` call. The blocking download holds a clone of the server, so
    /// the slot stays taken after the call itself is dropped.
    warm_slot: Option<CallPermit>,
    /// Deadline of one extraction call, including its wait for a slot; `None` on stdio and when
    /// `XBERG_REQUEST_TIMEOUT_SECS` is `0`.
    tool_timeout: Option<std::time::Duration>,
}

impl Clone for XbergMcp {
    fn clone(&self) -> Self {
        Self {
            tool_router: self.tool_router.clone(),
            prompt_router: self.prompt_router.clone(),
            default_config: self.default_config.clone(),
            tasks: self.tasks.clone(),
            http_transport: self.http_transport,
            allow_caller_llm_env_credentials: self.allow_caller_llm_env_credentials,
            allow_local_paths: self.allow_local_paths,
            roots: self.roots.clone(),
            max_inputs: self.max_inputs,
            tool_slots: self.tool_slots.clone(),
            call_slots: self.call_slots.clone(),
            admitted: self.admitted.clone(),
            warm_slot: self.warm_slot.clone(),
            tool_timeout: self.tool_timeout,
        }
    }
}

#[tool_router]
impl XbergMcp {
    /// Create a new Xberg MCP server instance with default config.
    ///
    /// Uses the config file found by `ExtractionConfig::discover_with_path()` and applies its
    /// `concurrency` section. Falls back to default configuration if no config file is found.
    pub(crate) fn new() -> crate::Result<Self> {
        Ok(Self::with_config(Self::discover_config()?))
    }

    fn discover_config() -> crate::Result<ExtractionConfig> {
        match ExtractionConfig::discover_with_runtime()? {
            Some((path, config, runtime)) => {
                if let Some(runtime) = runtime {
                    crate::core::config::concurrency::configure_runtime(&runtime)?;
                }
                tracing::info!(path = %path.display(), "Loaded extraction config");
                Ok(config)
            }
            None => {
                tracing::info!("No config file found, using default configuration");
                Ok(ExtractionConfig::default())
            }
        }
    }

    /// Create a new Xberg MCP server instance with explicit config.
    ///
    /// # Arguments
    ///
    /// * `config` - Default extraction configuration for all tool calls
    pub(crate) fn with_config(config: ExtractionConfig) -> Self {
        Self::build(config, Roots::resolve(&McpConfig::from_env().roots))
    }

    fn build(config: ExtractionConfig, roots: Roots) -> Self {
        Self {
            tool_router: Self::tool_router(),
            prompt_router: super::prompts::build_prompt_router(),
            default_config: std::sync::Arc::new(config),
            tasks: TaskManager::new(),
            http_transport: false,
            allow_caller_llm_env_credentials: false,
            allow_local_paths: true,
            roots,
            max_inputs: Some(crate::core::ServerConfig::mcp_library_defaults().max_inputs_per_request)
                .filter(|limit| *limit > 0),
            tool_slots: None,
            call_slots: None,
            admitted: None,
            warm_slot: None,
            tool_timeout: None,
        }
    }

    /// Hold tool calls to `slots` and extraction calls to `timeout`.
    #[cfg_attr(not(any(test, feature = "mcp-http")), allow(dead_code))]
    fn with_tool_bounds(
        mut self,
        slots: Option<std::sync::Arc<Semaphore>>,
        timeout: Option<std::time::Duration>,
    ) -> Self {
        self.tool_slots = slots;
        self.tool_timeout = timeout;
        self
    }

    /// Refuse calls while `slots` has no free place.
    #[cfg_attr(not(feature = "mcp-http"), allow(dead_code))]
    fn with_call_slots(mut self, slots: Option<std::sync::Arc<Semaphore>>) -> Self {
        self.call_slots = slots;
        self
    }

    /// This call's place among the waiting and running calls, without waiting for one; `None`
    /// when unlimited.
    fn admit_call(&self) -> Result<Option<CallPermit>, rmcp::ErrorData> {
        if self.admitted.is_some() {
            return Ok(self.admitted.clone());
        }
        let Some(slots) = self.call_slots.clone() else {
            return Ok(None);
        };
        slots
            .try_acquire_owned()
            .map(|permit| Some(std::sync::Arc::new(permit)))
            .map_err(|_| rmcp::ErrorData::internal_error(SERVER_BUSY, None))
    }

    /// Run one extraction under the tool slot and deadline.
    ///
    /// A call that hits the deadline returns an error and drops the caller's cancellation guard,
    /// which cancels the extraction. The slot stays taken until the extraction has stopped.
    async fn run_extraction<F>(&self, work: F) -> Result<F::Output, rmcp::ErrorData>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        use tracing::Instrument;

        let call = self.admit_call()?;
        let deadline = self
            .tool_timeout
            .and_then(|timeout| Some((tokio::time::Instant::now().checked_add(timeout)?, timeout)));
        let permit = match deadline {
            Some((at, _)) => tokio::time::timeout_at(at, self.tool_slot())
                .await
                .map_err(|_| rmcp::ErrorData::internal_error(SERVER_BUSY, None))?,
            None => self.tool_slot().await,
        };
        let run = async move {
            let Some(permit) = permit else {
                return Ok(work.await);
            };
            let task = tokio::spawn(
                async move {
                    let _permit = permit;
                    let _call = call;
                    work.await
                }
                .in_current_span(),
            );
            task.await.map_err(|error| match error.try_into_panic() {
                Ok(payload) => std::panic::resume_unwind(payload),
                Err(_) => rmcp::ErrorData::internal_error("extraction task was cancelled", None),
            })
        };
        match deadline {
            Some((at, timeout)) => tokio::time::timeout_at(at, run).await.map_err(|_| {
                let seconds = timeout.as_secs();
                tracing::warn!("MCP tool call exceeded its deadline of {seconds} seconds");
                rmcp::ErrorData::internal_error(format!("request timed out after {seconds} seconds"), None)
            })?,
            None => run.await,
        }
    }

    /// A slot for one running tool, waiting for one to free; `None` when unlimited.
    async fn tool_slot(&self) -> Option<OwnedSemaphorePermit> {
        // The semaphore is never closed, so acquiring cannot fail.
        self.tool_slots.clone()?.acquire_owned().await.ok()
    }

    /// [`Self::tool_slot`], giving up when `cancelled` resolves first.
    async fn tool_slot_unless_cancelled(
        &self,
        cancelled: impl std::future::Future<Output = ()>,
    ) -> Result<Option<OwnedSemaphorePermit>, rmcp::ErrorData> {
        tokio::select! {
            biased;
            () = cancelled => Err(rmcp::ErrorData::internal_error("request was cancelled", None)),
            slot = self.tool_slot() => Ok(slot),
        }
    }

    /// Configure the server for the HTTP transport, where local paths are readable only when
    /// `allow_local_paths` is set and a caller's added or changed LLM stage runs only when
    /// `allow_caller_llm_env_credentials` is set.
    #[cfg_attr(not(any(test, feature = "mcp-http")), allow(dead_code))]
    pub(crate) fn for_http(mut self, allow_local_paths: bool, allow_caller_llm_env_credentials: bool) -> Self {
        self.http_transport = true;
        self.allow_local_paths = allow_local_paths;
        self.allow_caller_llm_env_credentials = allow_caller_llm_env_credentials;
        self
    }

    /// Refuse a call of one of [`ADMIN_TOOLS`] over HTTP unless its own request carried the
    /// admin token, which the bearer check records on the request.
    #[cfg_attr(not(feature = "mcp-http"), allow(unused_variables))]
    fn require_admin(&self, tool: &str, extensions: &Extensions) -> Result<(), rmcp::ErrorData> {
        if !self.http_transport || !ADMIN_TOOLS.contains(&tool) {
            return Ok(());
        }
        #[cfg(feature = "mcp-http")]
        if extensions
            .get::<axum::http::request::Parts>()
            .is_some_and(|parts| parts.extensions.get::<crate::api::auth::AdminCredential>().is_some())
        {
            return Ok(());
        }
        Err(rmcp::ErrorData::invalid_request(ADMIN_TOKEN_REQUIRED, None))
    }

    /// The roots a stdio client declares, which replace the configured ones for this call.
    /// An HTTP client is not asked: its directories are on its own machine.
    #[allow(deprecated)] // `roots` is deprecated by SEP-2577 and still what current clients send.
    async fn client_roots(
        &self,
        tool: &str,
        context: &rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> Option<Roots> {
        if self.http_transport
            || !PATH_TOOLS.contains(&tool)
            || !context.client_capabilities().is_some_and(|caps| caps.roots.is_some())
        {
            return None;
        }
        match tokio::time::timeout(CLIENT_ROOTS_TIMEOUT, context.peer.list_roots()).await {
            Ok(Ok(listed)) => Some(Roots::from_client(listed.roots.iter().map(|root| root.uri.as_str()))),
            Ok(Err(error)) => {
                tracing::warn!(%error, "the client did not list its roots; using the configured ones");
                None
            }
            Err(_) => {
                tracing::warn!("the client did not list its roots in time; using the configured ones");
                None
            }
        }
    }

    /// Replace a local input's path or `file://` URI with its canonical form, so the file that
    /// is opened is the one that was checked against the roots.
    fn confine_to_roots(&self, input: &mut crate::ExtractInput) -> Result<(), rmcp::ErrorData> {
        if input.kind != crate::ExtractInputKind::Uri {
            return Ok(());
        }
        let Some(uri) = input.uri.as_deref() else {
            return Ok(());
        };
        let is_file_uri = uri.starts_with("file://");
        // The engine rejects any other scheme without reading anything.
        if remote::is_remote_uri(uri) || (!is_file_uri && uri.contains("://")) {
            return Ok(());
        }
        let confined = self.roots.check(uri).and_then(|path| {
            if is_file_uri {
                url::Url::from_file_path(path).ok().map(String::from)
            } else {
                path.into_os_string().into_string().ok()
            }
        });
        input.uri = Some(confined.ok_or_else(outside_roots)?);
        Ok(())
    }

    /// Map an extraction error for the client. Over HTTP, server filesystem paths in the message
    /// become `<path>` and the full error is logged.
    fn xberg_error(&self, error: crate::XbergError) -> rmcp::ErrorData {
        let fixed = self.public_filesystem_message(&error);
        let mut mapped = super::errors::map_xberg_error_to_mcp(error);
        if let Some(fixed) = fixed {
            tracing::warn!(error = %mapped.message, "MCP tool call failed");
            mapped.message = fixed.into();
            return mapped;
        }
        mapped.message = self
            .client_message(std::mem::take(&mut mapped.message).into_owned())
            .into();
        mapped
    }

    /// Over HTTP, the fixed public message of a filesystem-backed error, whose text is not shown.
    fn public_filesystem_message(&self, error: &crate::XbergError) -> Option<&'static str> {
        self.http_transport
            .then(|| crate::core::config::remote_errors::filesystem_error_message(error))
            .flatten()
    }

    /// An internal error for a failed model download: `context` with the error's public message.
    #[cfg_attr(
        not(any(test, paddle_ocr, feature = "embeddings", feature = "ner-onnx")),
        allow(dead_code)
    )]
    fn download_error(&self, context: String, error: crate::XbergError) -> rmcp::ErrorData {
        if !self.http_transport {
            return rmcp::ErrorData::internal_error(format!("{context}: {error}"), None);
        }
        let full_message = error.to_string();
        let public = crate::core::config::remote_errors::public_error_message(&error, &full_message);
        if public != full_message {
            tracing::warn!(error = %full_message, "{context}");
        }
        rmcp::ErrorData::internal_error(format!("{context}: {public}"), None)
    }

    /// An internal error for a failed model download whose error is not an `XbergError` and may
    /// name a path: over HTTP the client gets only `context` and the full error is logged.
    #[cfg_attr(
        not(any(test, feature = "formula-recognition", feature = "layout-detection")),
        allow(dead_code)
    )]
    fn opaque_download_error(&self, context: &str, error: &dyn std::fmt::Display) -> rmcp::ErrorData {
        if !self.http_transport {
            return rmcp::ErrorData::internal_error(format!("{context}: {error}"), None);
        }
        tracing::warn!(error = %error, "{context}");
        rmcp::ErrorData::internal_error(context.to_string(), None)
    }

    /// `message` as shown to the client: over HTTP, server filesystem paths become `<path>` and
    /// the full message is logged.
    fn client_message(&self, message: String) -> String {
        if !self.http_transport {
            return message;
        }
        let redacted = crate::core::config::remote_errors::redact_paths(&message);
        if redacted != message {
            tracing::warn!(error = %message, "MCP tool call failed");
        }
        redacted
    }

    /// Over HTTP, redact server filesystem paths in the result's per-input error messages.
    fn redact_result_errors(&self, output: &mut crate::ExtractionResult) {
        if self.http_transport {
            crate::core::config::remote_errors::redact_error_items(&mut output.errors);
        }
    }

    /// The cache directory as shown to the client: hidden over HTTP.
    fn client_cache_dir(&self, cache_dir: &std::path::Path) -> String {
        if self.http_transport {
            crate::core::config::remote_errors::REDACTED_PATH.to_string()
        } else {
            cache_dir.to_string_lossy().into_owned()
        }
    }

    /// The rules this server's transport applies to its callers.
    fn policy(&self) -> RemotePolicy {
        RemotePolicy {
            remote_caller: self.http_transport,
            allow_local_paths: self.allow_local_paths,
            allow_caller_llm_env_credentials: self.allow_caller_llm_env_credentials,
        }
    }

    /// Merge the caller's request config over the server config.
    fn request_config(&self, caller: Option<serde_json::Value>) -> Result<ExtractionConfig, rmcp::ErrorData> {
        self.policy()
            .resolve_request(&self.default_config, caller.as_ref())
            .map_err(|error| rmcp::ErrorData::invalid_params(error.reason, None))
    }

    fn hold_input_to_server_limits(&self, input: &mut crate::ExtractInput) {
        if let Some(config) = input.config.as_mut() {
            crate::core::config::request_security::adopt_file_operator_bounds(config, &self.default_config);
        }
    }

    /// On HTTP, reject a parsed per-input override whose LLM stage differs from the request's
    /// effective stage, unless the operator opted in.
    fn reject_remote_input_llm_stage(
        &self,
        input: &crate::ExtractInput,
        effective: &ExtractionConfig,
    ) -> Result<(), rmcp::ErrorData> {
        if let Some(config) = input.config.as_ref() {
            self.policy()
                .check_input_llm_stages(effective, config)
                .map_err(|error| rmcp::ErrorData::invalid_params(error.reason, None))?;
        }
        Ok(())
    }

    /// Without local access, disable local URLs for the request and its per-input overrides.
    /// Runs before the inputs are parsed so their overrides inherit the disabled flags.
    fn apply_local_path_policy(&self, config: &mut ExtractionConfig) {
        self.policy().apply_local_path_policy(config);
    }

    fn reject_local_input(&self, input: &crate::ExtractInput) -> Result<(), rmcp::ErrorData> {
        if input.kind == crate::ExtractInputKind::Uri && self.policy().rejects_local(input.uri.as_deref()) {
            return Err(rmcp::ErrorData::invalid_params(LOCAL_URI_INPUTS_DISABLED, None));
        }
        Ok(())
    }

    /// Extract content from bytes or a URI.
    #[tool(
        description = "Extract content from bytes, a local path, file:// URI, remote document URL, or website URL.",
        annotations(title = "Extract", read_only_hint = false, idempotent_hint = true, open_world_hint = true),
        output_schema = rmcp::handler::server::common::schema_for_output::<super::schema::ExtractionResult>()
    )]
    async fn extract(
        &self,
        Parameters(params): Parameters<super::params::ExtractParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let use_toon = params.response_format == Some(super::params::ResponseFormat::Toon);
        let max_chars = output_char_limit(params.max_output_chars)?;

        let mut config = self.request_config(params.config)?;
        apply_pdf_password(&mut config, params.pdf_password)?;
        self.apply_local_path_policy(&mut config);
        let mut input = parse_extract_input(params.input, &config)?;
        self.hold_input_to_server_limits(&mut input);
        self.reject_remote_input_llm_stage(&input, &config)?;
        self.reject_local_input(&input)?;
        self.confine_to_roots(&mut input)?;

        let cancel_on_drop = crate::cancellation::CancelOnDrop::new();
        let options = cancel_on_drop.options();
        let output = self
            .run_extraction(async move { crate::extract_with_options(input, &config, &options).await })
            .await?;
        cancel_on_drop.disarm();
        let mut output = output.map_err(|error| self.xberg_error(error))?;
        self.redact_result_errors(&mut output);
        Ok(tool_output(&output, use_toon, max_chars))
    }

    /// Extract content from multiple bytes or URI inputs.
    #[tool(
        description = "Extract content from multiple bytes, local paths, file:// URIs, remote document URLs, or website URLs.",
        annotations(title = "Extract Batch", read_only_hint = false, idempotent_hint = true, open_world_hint = true),
        output_schema = rmcp::handler::server::common::schema_for_output::<super::schema::ExtractionResult>()
    )]
    async fn extract_batch(
        &self,
        Parameters(params): Parameters<super::params::ExtractBatchParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        if let Some(limit) = self.max_inputs
            && params.inputs.len() > limit
        {
            return Err(rmcp::ErrorData::invalid_params(
                crate::core::config::request_limits::too_many_inputs_message(params.inputs.len(), limit),
                None,
            ));
        }
        let use_toon = params.response_format == Some(super::params::ResponseFormat::Toon);
        let max_chars = output_char_limit(params.max_output_chars)?;

        let mut config = self.request_config(params.config)?;
        apply_pdf_password(&mut config, params.pdf_password)?;
        self.apply_local_path_policy(&mut config);
        let mut inputs = params
            .inputs
            .into_iter()
            .map(|input| {
                let mut input = parse_extract_input(input, &config)?;
                self.hold_input_to_server_limits(&mut input);
                self.reject_remote_input_llm_stage(&input, &config)?;
                Ok(input)
            })
            .collect::<Result<Vec<_>, rmcp::ErrorData>>()?;
        for input in &mut inputs {
            self.reject_local_input(input)?;
            self.confine_to_roots(input)?;
        }

        let cancel_on_drop = crate::cancellation::CancelOnDrop::new();
        let options = cancel_on_drop.options();
        let output = self
            .run_extraction(async move { crate::extract_batch_with_options(inputs, &config, &options).await })
            .await?;
        cancel_on_drop.disarm();
        let mut output = output.map_err(|error| self.xberg_error(error))?;
        self.redact_result_errors(&mut output);
        Ok(tool_output(&output, use_toon, max_chars))
    }

    /// Detect the MIME type of a file.
    ///
    /// This tool identifies the file format, useful for determining which extractor to use.
    #[tool(
        description = "Detect the MIME type of a file. Returns the detected MIME type string.",
        annotations(title = "Detect MIME Type", read_only_hint = true, idempotent_hint = true),
        output_schema = rmcp::handler::server::common::schema_for_output::<super::schema::DetectMimeTypeOutput>()
    )]
    fn detect_mime_type(
        &self,
        Parameters(params): Parameters<super::params::DetectMimeTypeParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        use crate::core::mime::detect_mime_type;

        if !self.allow_local_paths {
            return Err(rmcp::ErrorData::invalid_params(LOCAL_URI_INPUTS_DISABLED, None));
        }
        let path = self.roots.check(&params.path).ok_or_else(outside_roots)?;
        let mime_type = detect_mime_type(path, params.use_content).map_err(|error| self.xberg_error(error))?;

        let dto = super::schema::DetectMimeTypeOutput {
            mime_type: mime_type.clone(),
        };
        let mut tool_result = CallToolResult::success(vec![ContentBlock::text(mime_type)]);
        tool_result.structured_content = serde_json::to_value(&dto).ok();
        Ok(tool_result)
    }

    /// Get cache statistics.
    ///
    /// This tool returns statistics about the cache including total files, size, and disk space.
    #[tool(
        description = "Get cache statistics including total files, size, and available disk space.",
        annotations(title = "Cache Stats", read_only_hint = true, idempotent_hint = true),
        output_schema = rmcp::handler::server::common::schema_for_output::<super::schema::CacheStatsOutput>()
    )]
    fn cache_stats(
        &self,
        Parameters(_): Parameters<super::params::EmptyParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        use crate::cache;

        let cache_dir = crate::cache_dir::resolve_cache_base();

        let stats = cache::get_cache_metadata(&cache_dir).map_err(|error| self.xberg_error(error))?;

        let response = format!(
            "Cache Statistics\n\
             ================\n\
             Directory: {}\n\
             Total files: {}\n\
             Total size: {:.2} MB\n\
             Available space: {:.2} MB\n\
             Oldest file age: {:.2} days\n\
             Newest file age: {:.2} days",
            self.client_cache_dir(&cache_dir),
            stats.total_files,
            stats.total_size_mb,
            stats.available_space_mb,
            stats.oldest_file_age_days,
            stats.newest_file_age_days
        );

        let dto = super::schema::CacheStatsOutput {
            directory: self.client_cache_dir(&cache_dir),
            total_files: stats.total_files as u64,
            total_size_mb: stats.total_size_mb,
            available_space_mb: stats.available_space_mb,
        };
        let mut tool_result = CallToolResult::success(vec![ContentBlock::text(response)]);
        tool_result.structured_content = serde_json::to_value(&dto).ok();
        Ok(tool_result)
    }

    /// List all supported document formats.
    ///
    /// This tool returns all file extensions and MIME types that Xberg can process.
    #[tool(
        description = "List all supported document formats with their file extensions and MIME types.",
        annotations(title = "List Formats", read_only_hint = true, idempotent_hint = true),
        output_schema = rmcp::handler::server::common::schema_for_output::<super::schema::ListFormatsOutput>()
    )]
    fn list_formats(
        &self,
        Parameters(_): Parameters<super::params::EmptyParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let formats = crate::core::mime::list_supported_formats();
        let response = serde_json::to_string_pretty(&formats).unwrap_or_default();
        let dto = super::schema::ListFormatsOutput {
            formats: formats
                .into_iter()
                .map(|f| serde_json::to_value(f).unwrap_or_default())
                .collect(),
        };
        let mut tool_result = CallToolResult::success(vec![ContentBlock::text(response)]);
        tool_result.structured_content = serde_json::to_value(&dto).ok();
        Ok(tool_result)
    }

    /// Clear the Xberg-managed cache.
    ///
    /// Shared Hugging Face Hub model cache files are intentionally excluded.
    #[tool(
        description = "Clear Xberg-managed cache files. Shared Hugging Face Hub model cache files are not removed.",
        annotations(title = "Clear Cache", read_only_hint = false, destructive_hint = true),
        output_schema = rmcp::handler::server::common::schema_for_output::<super::schema::CacheClearOutput>()
    )]
    fn cache_clear(
        &self,
        Parameters(_): Parameters<super::params::EmptyParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        use crate::cache;

        let cache_dir = crate::cache_dir::resolve_cache_base();

        let (removed_files, freed_mb) =
            cache::clear_cache_directory(&cache_dir).map_err(|error| self.xberg_error(error))?;

        let response = format!(
            "Xberg-managed cache cleared successfully\n\
             Directory: {}\n\
             Removed files: {}\n\
             Freed space: {:.2} MB\n\
             Shared Hugging Face cache cleared: no",
            self.client_cache_dir(&cache_dir),
            removed_files,
            freed_mb
        );

        let dto = super::schema::CacheClearOutput {
            directory: self.client_cache_dir(&cache_dir),
            removed_files: removed_files as u64,
            freed_mb,
        };
        let mut tool_result = CallToolResult::success(vec![ContentBlock::text(response)]);
        tool_result.structured_content = serde_json::to_value(&dto).ok();
        Ok(tool_result)
    }

    /// Get Xberg version information.
    ///
    /// Returns the current version of the Xberg library.
    #[tool(
        description = "Get the current Xberg library version.",
        annotations(title = "Get Version", read_only_hint = true, idempotent_hint = true),
        output_schema = rmcp::handler::server::common::schema_for_output::<super::schema::VersionOutput>()
    )]
    fn get_version(
        &self,
        Parameters(_): Parameters<super::params::EmptyParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let version = env!("CARGO_PKG_VERSION");
        let dto = super::schema::VersionOutput {
            version: version.to_string(),
        };
        let response = serde_json::to_string_pretty(&dto).unwrap_or_default();
        let mut tool_result = CallToolResult::success(vec![ContentBlock::text(response)]);
        tool_result.structured_content = serde_json::to_value(&dto).ok();
        Ok(tool_result)
    }

    /// Get model manifest with expected model files and checksums.
    ///
    /// Returns a manifest of all model files Xberg expects, including
    /// their sizes and SHA256 checksums.
    #[tool(
        description = "Get model manifest listing expected model files, sizes, and SHA256 checksums.",
        annotations(title = "Cache Manifest", read_only_hint = true, idempotent_hint = true),
        output_schema = rmcp::handler::server::common::schema_for_output::<super::schema::CacheManifestOutput>()
    )]
    fn cache_manifest(
        &self,
        Parameters(_): Parameters<super::params::EmptyParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let manifest = crate::models::manifest();
        let total_size_bytes: u64 = manifest.iter().map(|entry| entry.size_bytes).sum();
        let entries: Vec<serde_json::Value> = manifest
            .iter()
            .map(|entry| serde_json::to_value(entry).unwrap_or_default())
            .collect();
        let version = env!("CARGO_PKG_VERSION");

        let dto = super::schema::CacheManifestOutput {
            xberg_version: version.to_string(),
            model_count: entries.len(),
            total_size_bytes,
            models: entries,
        };
        let response = serde_json::to_string_pretty(&dto).unwrap_or_default();
        let mut tool_result = CallToolResult::success(vec![ContentBlock::text(response)]);
        tool_result.structured_content = serde_json::to_value(&dto).ok();
        Ok(tool_result)
    }

    /// Download and cache model files.
    ///
    /// Eagerly downloads model files so they are available for offline use.
    /// Hugging Face artifacts remain in the standard shared HF cache.
    #[tool(
        description = "Download model files for offline use. Hugging Face artifacts, including GLiNER NER models, remain in the standard shared HF cache.",
        annotations(
            title = "Cache Warm",
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        ),
        output_schema = rmcp::handler::server::common::schema_for_output::<super::schema::CacheWarmOutput>()
    )]
    async fn cache_warm(
        &self,
        Parameters(params): Parameters<super::params::CacheWarmParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let server = self.clone();
        run_blocking_warm(move || server.cache_warm_blocking(params)).await
    }

    /// The body of the `cache_warm` tool. Blocking.
    #[allow(unused_mut)]
    fn cache_warm_blocking(&self, params: super::params::CacheWarmParams) -> Result<CallToolResult, rmcp::ErrorData> {
        if let Some(ref name) = params.embedding_model
            && name.trim().is_empty()
        {
            return Err(rmcp::ErrorData::invalid_params(
                "Field 'embedding_model' must not be empty. Omit the field or provide a valid preset name.".to_string(),
                None,
            ));
        }
        if let Some(ref name) = params.ner_model
            && name.trim().is_empty()
        {
            return Err(rmcp::ErrorData::invalid_params(
                "Field 'ner_model' must not be empty. Omit the field or provide a valid model name.".to_string(),
                None,
            ));
        }

        let cache_base = resolve_cache_base();

        let mut available: Vec<String> = Vec::new();
        let mut downloaded: Vec<String> = Vec::new();
        let mut already_cached: Vec<String> = Vec::new();

        #[cfg(paddle_ocr)]
        {
            let paddle_dir = cache_base.join("paddle-ocr");
            let manager = crate::paddle_ocr::ModelManager::new(paddle_dir);
            manager
                .ensure_all_models()
                .map_err(|e| self.download_error("Failed to download PaddleOCR models".to_string(), e))?;
            record_warmed_model(
                &mut available,
                &mut downloaded,
                &mut already_cached,
                "paddle-ocr v2 (server+mobile det, cls, doc_ori, unified+per-script rec)".to_string(),
                CacheWarmDisposition::AvailabilityConfirmed,
            );
        }

        #[cfg(feature = "formula-recognition")]
        {
            let formula_dir = cache_base.join("formula-recognition");
            let was_cached = crate::formula_recognition::models_cached_in(Some(&formula_dir));
            crate::formula_recognition::ensure_models_in(Some(&formula_dir))
                .map_err(|e| self.opaque_download_error("Failed to download formula recognition models", &e))?;
            record_warmed_model(
                &mut available,
                &mut downloaded,
                &mut already_cached,
                "formula-recognition (latex_ocr)".to_string(),
                if was_cached {
                    CacheWarmDisposition::AlreadyCached
                } else {
                    CacheWarmDisposition::Downloaded
                },
            );
        }

        #[cfg(feature = "layout-detection")]
        {
            let layout_dir = cache_base.join("layout");
            let manager = crate::layout::LayoutModelManager::new(Some(layout_dir));
            let rtdetr_was_cached = manager.is_rtdetr_cached();
            let tatr_was_cached = manager.is_tatr_cached();
            if rtdetr_was_cached && tatr_was_cached {
                record_warmed_model(
                    &mut available,
                    &mut downloaded,
                    &mut already_cached,
                    "layout (rtdetr, tatr)".to_string(),
                    CacheWarmDisposition::AlreadyCached,
                );
            } else {
                manager
                    .ensure_all_models()
                    .map_err(|e| self.opaque_download_error("Failed to download layout models", &e))?;
                let disposition = if !rtdetr_was_cached && !tatr_was_cached {
                    CacheWarmDisposition::Downloaded
                } else {
                    CacheWarmDisposition::AvailabilityConfirmed
                };
                record_warmed_model(
                    &mut available,
                    &mut downloaded,
                    &mut already_cached,
                    "layout (rtdetr, tatr)".to_string(),
                    disposition,
                );
            }
        }

        #[cfg(feature = "embeddings")]
        {
            let embeddings_dir = cache_base.join("embeddings");
            let presets_to_warm: Vec<crate::EmbeddingPreset> = if params.all_embeddings {
                crate::embeddings::EMBEDDING_PRESETS.clone()
            } else if let Some(ref name) = params.embedding_model {
                match crate::embeddings::get_preset(name) {
                    Some(preset) => vec![preset],
                    None => {
                        let available: Vec<String> = crate::embeddings::list_presets();
                        return Err(rmcp::ErrorData::invalid_params(
                            format!(
                                "Unknown embedding preset '{}'. Available: {}",
                                name,
                                available.join(", ")
                            ),
                            None,
                        ));
                    }
                }
            } else {
                vec![]
            };

            for preset in &presets_to_warm {
                let label = format!("embedding ({})", preset.name);
                let config = crate::core::config::EmbeddingConfig {
                    model: crate::core::config::EmbeddingModelType::Preset {
                        name: preset.name.clone(),
                    },
                    cache_dir: Some(embeddings_dir.clone()),
                    show_download_progress: false,
                    ..Default::default()
                };
                crate::models::warm(crate::models::WarmTarget::Embedding(&config)).map_err(|e| {
                    self.download_error(format!("Failed to download embedding model '{}'", preset.name), e)
                })?;
                record_warmed_model(
                    &mut available,
                    &mut downloaded,
                    &mut already_cached,
                    label,
                    CacheWarmDisposition::AvailabilityConfirmed,
                );
            }
        }

        #[cfg(not(feature = "embeddings"))]
        {
            if params.all_embeddings || params.embedding_model.is_some() {
                return Err(rmcp::ErrorData::invalid_params(
                    "Embedding model warming requires the 'embeddings' feature to be enabled".to_string(),
                    None,
                ));
            }
        }

        #[cfg(feature = "ner-onnx")]
        {
            if params.ner || params.all_ner_models || params.ner_model.is_some() {
                let models_to_warm: Vec<String> = if params.all_ner_models {
                    crate::text::ner::known_models().iter().map(|s| s.to_string()).collect()
                } else if let Some(ref name) = params.ner_model {
                    vec![name.clone()]
                } else {
                    vec![crate::text::ner::default_model_name().to_string()]
                };

                for model in &models_to_warm {
                    crate::text::ner::download_model(model, None)
                        .map_err(|e| self.download_error(format!("Failed to download NER model '{model}'"), e))?;
                    record_warmed_model(
                        &mut available,
                        &mut downloaded,
                        &mut already_cached,
                        ner_warm_label(model),
                        CacheWarmDisposition::AvailabilityConfirmed,
                    );
                }
            }
        }

        #[cfg(not(feature = "ner-onnx"))]
        {
            if params.ner || params.all_ner_models || params.ner_model.is_some() {
                return Err(rmcp::ErrorData::invalid_params(
                    "NER model warming requires the 'ner-onnx' feature to be enabled".to_string(),
                    None,
                ));
            }
        }

        let dto = super::schema::CacheWarmOutput {
            cache_dir: self.client_cache_dir(&cache_base),
            available,
            downloaded,
            already_cached,
        };

        let response = serde_json::json!({
            "cache_dir": dto.cache_dir,
            "xberg_cache_dir": dto.cache_dir,
            "hugging_face_cache": if params.ner || params.all_ner_models || params.ner_model.is_some() {
                Some("HF_HUB_CACHE/HF_HOME/platform default")
            } else {
                None
            },
            "available": dto.available.clone(),
            "downloaded": dto.downloaded.clone(),
            "already_cached": dto.already_cached.clone(),
        });

        let mut tool_result = CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&response).unwrap_or_default(),
        )]);
        tool_result.structured_content = serde_json::to_value(&dto).ok();
        Ok(tool_result)
    }
}

impl XbergMcp {
    /// Materialize a SEP-2663 task for `request` and return its
    /// `CreateTaskResult` handle. Only called for tool names in
    /// [`TASK_ELIGIBLE_TOOLS`] once the caller has confirmed the client
    /// declared the tasks extension capability; unknown names are rejected
    /// rather than silently falling back to synchronous execution, since a
    /// caller reaching this method already committed to the task path.
    ///
    /// Cancellation is cooperative (SEP-2663): a `tasks/cancel` unblocks
    /// [`rmcp::task_manager::TaskContext::cancelled`] and the task settles as
    /// `cancelled` immediately. A cancelled `extract` or `extract_batch` drops
    /// its future, which cancels the extraction's token so it stops at its next
    /// checkpoint; `cache_warm` downloads may keep running to completion.
    fn spawn_task_for_tool(&self, request: CallToolRequestParams) -> Result<CallToolResponse, rmcp::ErrorData> {
        let arguments = serde_json::Value::Object(request.arguments.unwrap_or_default());
        let mut server = self.clone();
        server.admitted = server.admit_call()?;

        let task = match request.name.as_ref() {
            "extract" => {
                let params: super::params::ExtractParams = serde_json::from_value(arguments)
                    .map_err(|e| rmcp::ErrorData::invalid_params(format!("Invalid extract params: {e}"), None))?;
                self.tasks
                    .spawn(TaskOptions::new().with_ttl_ms(EXTRACTION_TASK_TTL_MS), move |ctx| {
                        Box::pin(async move {
                            tokio::select! {
                                _ = ctx.cancelled() => Err(TaskExit::Cancelled),
                                result = server.extract(Parameters(params)) => result.map_err(TaskExit::Error),
                            }
                        })
                    })
            }
            "extract_batch" => {
                let params: super::params::ExtractBatchParams = serde_json::from_value(arguments)
                    .map_err(|e| rmcp::ErrorData::invalid_params(format!("Invalid extract_batch params: {e}"), None))?;
                self.tasks
                    .spawn(TaskOptions::new().with_ttl_ms(EXTRACTION_TASK_TTL_MS), move |ctx| {
                        Box::pin(async move {
                            tokio::select! {
                                _ = ctx.cancelled() => Err(TaskExit::Cancelled),
                                result = server.extract_batch(Parameters(params)) => result.map_err(TaskExit::Error),
                            }
                        })
                    })
            }
            "cache_warm" => {
                let params: super::params::CacheWarmParams = serde_json::from_value(arguments)
                    .map_err(|e| rmcp::ErrorData::invalid_params(format!("Invalid cache_warm params: {e}"), None))?;
                self.tasks
                    .spawn(TaskOptions::new().with_ttl_ms(CACHE_WARM_TASK_TTL_MS), move |ctx| {
                        Box::pin(async move {
                            // The slot frees when the download ends, not when the task is cancelled.
                            let warm = async move {
                                server.warm_slot = server.tool_slot().await.map(std::sync::Arc::new);
                                server.cache_warm(Parameters(params)).await
                            };
                            tokio::select! {
                                _ = ctx.cancelled() => Err(TaskExit::Cancelled),
                                result = warm => result.map_err(TaskExit::Error),
                            }
                        })
                    })
            }
            other => {
                return Err(rmcp::ErrorData::invalid_params(
                    format!("'{other}' is not a task-eligible tool"),
                    None,
                ));
            }
        };

        Ok(CallToolResponse::Task(CreateTaskResult::new(task)))
    }
}

/// Run model warm-up, which downloads and reads files, on the blocking thread pool.
async fn run_blocking_warm<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, rmcp::ErrorData> + Send + 'static,
) -> Result<T, rmcp::ErrorData> {
    let span = tracing::Span::current();
    tokio::task::spawn_blocking(move || span.in_scope(work))
        .await
        .map_err(|join_error| {
            rmcp::ErrorData::internal_error(format!("cache_warm task panicked: {join_error}"), None)
        })?
}

/// The label of a warmed NER model. It names the model, never its Hugging Face cache path.
#[cfg(any(test, feature = "ner-onnx"))]
fn ner_warm_label(model: &str) -> String {
    format!("ner gliner ({model}) (Hugging Face cache)")
}

fn outside_roots() -> rmcp::ErrorData {
    rmcp::ErrorData::invalid_params(OUTSIDE_ROOTS, None)
}

/// Resolve the cache base directory.
fn resolve_cache_base() -> std::path::PathBuf {
    crate::cache_dir::resolve_cache_base()
}

fn parse_extract_input(
    mut value: serde_json::Value,
    operator: &ExtractionConfig,
) -> Result<crate::ExtractInput, rmcp::ErrorData> {
    if let Some(config) = value.get_mut("config") {
        remote::prepare_input_override(operator, config)
            .map_err(|error| rmcp::ErrorData::invalid_params(error.reason, None))?;
    }
    let mut input = serde_json::from_value::<crate::ExtractInput>(value)
        .map_err(|error| rmcp::ErrorData::invalid_params(format!("Invalid ExtractInput: {error}"), None))?;
    if let Some(config) = input.config.as_mut() {
        remote::adopt_input_operator_policy(config, operator);
    }
    Ok(input)
}

fn format_extraction_result_for_wire(output: &crate::ExtractionResult, use_toon: bool) -> String {
    if use_toon {
        serde_toon::to_string(output).unwrap_or_else(|error| {
            tracing::error!(%error, "Failed to serialize extraction result to TOON, falling back to JSON");
            serde_json::to_string(output).unwrap_or_default()
        })
    } else {
        serde_json::to_string(output).unwrap_or_default()
    }
}

/// The text block's character limit for a call that asked for `requested`.
fn output_char_limit(requested: Option<usize>) -> Result<usize, rmcp::ErrorData> {
    match requested {
        Some(0) => Err(rmcp::ErrorData::invalid_params(
            "max_output_chars must be greater than zero".to_string(),
            None,
        )),
        Some(limit) => Ok(limit.min(MAX_OUTPUT_CHARS_LIMIT)),
        None => Ok(DEFAULT_MAX_OUTPUT_CHARS),
    }
}

/// The result of an extraction tool: the document content in the text block, cut at
/// `max_chars` characters, and its metadata in `structured_content`.
fn tool_output(output: &crate::ExtractionResult, use_toon: bool, max_chars: usize) -> CallToolResult {
    let mut text = format_extraction_result_for_wire(output, use_toon);
    let total_chars = text.chars().count();
    let truncated = match text.char_indices().nth(max_chars) {
        Some((cut, _)) => {
            text.truncate(cut);
            true
        }
        None => false,
    };

    let structured = serde_json::to_value(output).ok().map(|mut value| {
        let results = value.get_mut("results").and_then(serde_json::Value::as_array_mut);
        for result in results.into_iter().flatten() {
            if let Some(fields) = result.as_object_mut() {
                fields.retain(|name, _| STRUCTURED_RESULT_FIELDS.contains(&name.as_str()));
                drop_code_content(fields);
            }
        }
        value["truncated"] = truncated.into();
        value["total_chars"] = total_chars.into();
        value
    });

    let mut tool_result = CallToolResult::success(vec![ContentBlock::text(text)]);
    tool_result.structured_content = structured;
    tool_result
}

/// Source code metadata carries the file's text in `chunks` and `data`.
fn drop_code_content(result: &mut serde_json::Map<String, serde_json::Value>) {
    let format = result
        .get_mut("metadata")
        .and_then(|metadata| metadata.get_mut("format"))
        .and_then(serde_json::Value::as_object_mut);
    if let Some(format) = format
        && format.get("format_type").and_then(serde_json::Value::as_str) == Some("code")
    {
        format.remove("chunks");
        format.remove("data");
    }
}

fn apply_pdf_password(config: &mut ExtractionConfig, password: Option<String>) -> Result<(), rmcp::ErrorData> {
    let Some(password) = password else {
        return Ok(());
    };
    if password.is_empty() {
        return Err(rmcp::ErrorData::invalid_params(
            "pdf_password must not be empty when set".to_string(),
            None,
        ));
    }

    #[cfg(feature = "pdf")]
    {
        let pdf_options = config
            .pdf_options
            .get_or_insert_with(crate::core::config::pdf::PdfConfig::default);
        pdf_options.passwords.get_or_insert_with(Vec::new).push(password);
        Ok(())
    }

    #[cfg(not(feature = "pdf"))]
    {
        let _ = config;
        Err(rmcp::ErrorData::invalid_params(
            "pdf_password requires the 'pdf' feature to be enabled".to_string(),
            None,
        ))
    }
}

/// Handle completion requests for prompt arguments and resource URIs.
fn complete_impl(request: CompleteRequestParams) -> Result<CompleteResult, rmcp::ErrorData> {
    use rmcp::model::{CompletionInfo, Reference};

    let arg_name = &request.argument.name;
    let arg_value = &request.argument.value;

    let candidates: Vec<String> = match &request.r#ref {
        Reference::Prompt(prompt_ref) => match (prompt_ref.name.as_str(), arg_name.as_str()) {
            (_, "languages") => complete_ocr_languages(arg_value),
            (_, "preset") => complete_embedding_presets(arg_value),
            (_, "chunker_type") => complete_chunker_types(arg_value),
            (_, "output_format") => complete_output_formats(arg_value),
            _ => vec![],
        },
        Reference::Resource(_) => vec![],
        _ => vec![],
    };

    let completion = CompletionInfo::with_all_values(candidates).unwrap_or_default();
    Ok(CompleteResult::new(completion))
}

/// Return OCR language code completions filtered by the given prefix.
fn complete_ocr_languages(prefix: &str) -> Vec<String> {
    let all = [
        "afr", "amh", "ara", "asm", "aze", "bel", "ben", "bod", "bos", "bul", "cat", "ceb", "ces", "chi_sim",
        "chi_tra", "chr", "cos", "cym", "dan", "deu", "div", "dzo", "ell", "eng", "enm", "epo", "est", "eus", "fao",
        "fas", "fil", "fin", "fra", "frm", "gle", "glg", "grc", "guj", "hat", "heb", "hin", "hrv", "hun", "hye", "iku",
        "ind", "isl", "ita", "ita_old", "jav", "jpn", "kan", "kat", "kaz", "khm", "kir", "kor", "kur", "lao", "lat",
        "lav", "lit", "ltz", "mal", "mar", "mkd", "mlt", "mon", "mri", "msa", "mya", "nep", "nor", "oci", "ori", "pan",
        "pol", "por", "pus", "ron", "rus", "san", "sin", "slk", "slv", "snd", "spa", "spa_old", "sqi", "srp", "swa",
        "swe", "syr", "tam", "tat", "tel", "tgk", "tgl", "tha", "tir", "ton", "tur", "uig", "ukr", "urd", "uzb", "vie",
        "yid", "yor",
    ];
    let last = prefix.split(',').next_back().unwrap_or(prefix).trim();
    all.iter()
        .filter(|lang| lang.starts_with(last))
        .map(|s| s.to_string())
        .take(20)
        .collect()
}

/// Return embedding preset completions filtered by prefix.
fn complete_embedding_presets(prefix: &str) -> Vec<String> {
    #[cfg(feature = "embedding-presets")]
    let presets = crate::embeddings::list_presets();
    #[cfg(not(feature = "embedding-presets"))]
    let presets: Vec<String> = Vec::new();
    presets.into_iter().filter(|p| p.starts_with(prefix)).collect()
}

/// Return chunker type completions filtered by prefix.
fn complete_chunker_types(prefix: &str) -> Vec<String> {
    use crate::core::config::ChunkerType;

    [
        ChunkerType::Text,
        ChunkerType::Markdown,
        ChunkerType::Yaml,
        ChunkerType::Semantic,
    ]
    .iter()
    .filter_map(|chunker| serde_json::to_value(chunker).ok()?.as_str().map(str::to_string))
    .filter(|name| name.starts_with(prefix))
    .collect()
}

/// Return output format completions filtered by prefix.
fn complete_output_formats(prefix: &str) -> Vec<String> {
    super::params::ResponseFormat::ALL
        .iter()
        .map(|format| format.as_str())
        .filter(|name| name.starts_with(prefix))
        .map(str::to_string)
        .collect()
}

#[tool_handler]
impl ServerHandler for XbergMcp {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .enable_prompts()
            .enable_completions()
            .enable_tasks()
            .build();

        let server_info = Implementation::new("xberg-mcp", env!("CARGO_PKG_VERSION"))
            .with_title("Xberg Document Intelligence MCP Server")
            .with_description(
                "Document intelligence library for extracting content from PDFs, images, office documents, and more.",
            )
            .with_website_url("https://docs.xberg.io");

        InitializeResult::new(capabilities)
            .with_server_info(server_info)
            .with_instructions(
                "Extract content from documents in various formats. Supports PDFs, Word documents, \
                 Excel spreadsheets, images (with OCR), HTML, emails, and more. Scanned \
                 documents are OCR'd automatically. Pass config={\"ocr_mode\":{\"mode\":\"force\"}} to \
                 always use OCR even if text extraction succeeds, or \
                 config={\"ocr_mode\":{\"mode\":\"disabled\"}} to skip OCR entirely (images return \
                 metadata only).",
            )
    }

    /// Dispatch `tools/call`, materializing a SEP-2663 task for
    /// [`TASK_ELIGIBLE_TOOLS`] when the client declared the tasks extension
    /// capability, and falling back to the standard synchronous tool router
    /// otherwise (including for clients that never declared the capability).
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> Result<CallToolResponse, rmcp::ErrorData> {
        self.require_admin(&request.name, &context.extensions)?;
        let client_supports_tasks = context.client_capabilities().is_some_and(|caps| caps.supports_tasks());
        let scoped;
        let server = match self.client_roots(&request.name, &context).await {
            Some(roots) => {
                scoped = Self { roots, ..self.clone() };
                &scoped
            }
            None => self,
        };

        if client_supports_tasks && TASK_ELIGIBLE_TOOLS.contains(&request.name.as_ref()) {
            return server.spawn_task_for_tool(request);
        }

        // A model download legitimately runs for minutes, so `cache_warm` takes a slot and no
        // deadline, like the REST cache routes.
        let warming;
        let server = if request.name == "cache_warm" {
            let admitted = server.admit_call()?;
            let slot = server.tool_slot_unless_cancelled(context.ct.cancelled()).await?;
            warming = Self {
                admitted,
                warm_slot: slot.map(std::sync::Arc::new),
                ..server.clone()
            };
            &warming
        } else {
            server
        };
        let tcc = ToolCallContext::new(server, request, context);
        server.tool_router.call(tcc).await
    }

    /// SEP-2663 `tasks/get`: return the current task state.
    async fn get_task(
        &self,
        request: GetTaskParams,
        _context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> Result<GetTaskResult, rmcp::ErrorData> {
        Ok(GetTaskResult::new(self.tasks.get_task(&request.task_id)?))
    }

    /// SEP-2663 `tasks/update`: none of our task-eligible tools currently
    /// surface mid-task `inputRequests` (elicitation/sampling/roots), so
    /// this only exists to acknowledge the request per spec; it delegates to
    /// the shared [`TaskManager`], which ignores unknown/stale keys.
    async fn update_task(
        &self,
        request: UpdateTaskParams,
        _context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> Result<(), rmcp::ErrorData> {
        self.tasks.update_task(&request.task_id, request.input_responses)
    }

    /// SEP-2663 `tasks/cancel`: cooperative cancellation, see
    /// [`XbergMcp::spawn_task_for_tool`] for what "cooperative" means here.
    async fn cancel_task(
        &self,
        request: CancelTaskParams,
        _context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> Result<(), rmcp::ErrorData> {
        self.tasks.cancel_task(&request.task_id)
    }

    fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> impl std::future::Future<Output = Result<ListResourcesResult, rmcp::ErrorData>> + rmcp::service::MaybeSendFuture + '_
    {
        std::future::ready(Ok(super::resources::list_resources()))
    }

    fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> impl std::future::Future<Output = Result<ListResourceTemplatesResult, rmcp::ErrorData>>
    + rmcp::service::MaybeSendFuture
    + '_ {
        std::future::ready(Ok(super::resources::list_resource_templates()))
    }

    fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> impl std::future::Future<Output = Result<ReadResourceResponse, rmcp::ErrorData>> + rmcp::service::MaybeSendFuture + '_
    {
        std::future::ready(super::resources::read_resource(&request.uri).map(Into::into))
    }

    fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> impl std::future::Future<Output = Result<ListPromptsResult, rmcp::ErrorData>> + rmcp::service::MaybeSendFuture + '_
    {
        let prompts = self.prompt_router.list_all();
        std::future::ready(Ok(ListPromptsResult::with_all_items(prompts)))
    }

    fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> impl std::future::Future<Output = Result<GetPromptResponse, rmcp::ErrorData>> + rmcp::service::MaybeSendFuture + '_
    {
        let pr = self.prompt_router.clone();
        let pc = PromptContext::new(self, request.name, request.arguments, context);
        async move { pr.get_prompt(pc).await }
    }

    fn complete(
        &self,
        request: CompleteRequestParams,
        _context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> impl std::future::Future<Output = Result<CompleteResult, rmcp::ErrorData>> + rmcp::service::MaybeSendFuture + '_
    {
        std::future::ready(complete_impl(request))
    }
}

impl Default for XbergMcp {
    fn default() -> Self {
        Self::new().unwrap_or_else(|e| {
            #[cfg(feature = "api")]
            tracing::warn!("Failed to discover config, using default: {}", e);
            #[cfg(not(feature = "api"))]
            tracing::debug!("Warning: Failed to discover config, using default: {}", e);
            Self::with_config(ExtractionConfig::default())
        })
    }
}

/// Start the Xberg MCP server.
///
/// This function initializes and runs the MCP server using stdio transport.
/// It will block until the server is shut down.
///
/// # Errors
///
/// Returns an error if the server fails to start or encounters a fatal error.
///
/// # Example
///
/// ```rust,no_run
/// use xberg::mcp::start_mcp_server;
///
/// #[tokio::main]
/// async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
///     start_mcp_server().await?;
///     Ok(())
/// }
/// ```
#[cfg_attr(alef, alef(skip))]
pub async fn start_mcp_server() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let service = XbergMcp::new()?.serve(stdio()).await?;

    service.waiting().await?;
    Ok(())
}

/// Start MCP server with custom extraction config.
///
/// This variant allows specifying a custom extraction configuration
/// (e.g., loaded from a file) instead of using defaults.
#[cfg_attr(alef, alef(skip))]
pub async fn start_mcp_server_with_config(
    config: ExtractionConfig,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let service = XbergMcp::with_config(config).serve(stdio()).await?;

    service.waiting().await?;
    Ok(())
}

/// Start the MCP server on stdio with an extraction config and MCP settings.
///
/// `settings.roots` bounds local paths when the client declares no roots; empty means the
/// working directory.
///
/// # Errors
///
/// Returns an error if the server fails to start or encounters a fatal error.
#[cfg_attr(alef, alef(skip))]
pub async fn start_mcp_server_with_settings(
    config: ExtractionConfig,
    settings: McpConfig,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let server = XbergMcp::build(config, Roots::resolve(&settings.roots));
    let service = server.serve(stdio()).await?;

    service.waiting().await?;
    Ok(())
}

/// Build the rmcp Streamable HTTP server config, extending (never replacing) the
/// built-in loopback-only `allowed_hosts` default with any caller-supplied hosts.
///
/// Extending rather than replacing keeps `localhost`/`127.0.0.1`/`::1` working even when
/// the server also needs to accept a reverse-proxy or ingress hostname in the `Host`
/// header. Entries are trimmed and de-duplicated against the existing list; blank hosts
/// are ignored. An empty `extra_allowed_hosts` leaves rmcp's default unchanged.
///
/// `max_request_body_bytes` replaces rmcp's own body limit, so `/mcp` and the REST API accept
/// bodies of the same size.
#[cfg(feature = "mcp-http")]
fn build_streamable_http_config(
    extra_allowed_hosts: &[String],
    max_request_body_bytes: usize,
) -> StreamableHttpServerConfig {
    let mut config = StreamableHttpServerConfig::default().with_max_request_body_bytes(max_request_body_bytes);
    for host in extra_allowed_hosts {
        let host = host.trim();
        if !host.is_empty() && !config.allowed_hosts.iter().any(|existing| existing == host) {
            config.allowed_hosts.push(host.to_string());
        }
    }
    config
}

/// Start MCP server with HTTP Stream transport.
///
/// Uses rmcp's built-in StreamableHttpService for HTTP/SSE support per MCP spec.
///
/// # Arguments
///
/// * `host` - Host to bind to (e.g., "127.0.0.1" or "0.0.0.0")
/// * `port` - Port number (e.g., 8001)
/// * `extra_allowed_hosts` - Additional `Host` header values to accept, on top of rmcp's
///   loopback-only default (`localhost`, `127.0.0.1`, `::1`). Needed when the server runs
///   behind a reverse proxy or ingress that forwards a different hostname. Pass an empty
///   slice to keep the default loopback-only behavior.
///
/// # Example
///
/// ```no_run
/// use xberg::mcp::start_mcp_server_http;
///
/// #[tokio::main]
/// async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
///     start_mcp_server_http("127.0.0.1", 8001, &[]).await?;
///     Ok(())
/// }
/// ```
#[cfg(feature = "mcp-http")]
#[cfg_attr(alef, alef(skip))]
pub async fn start_mcp_server_http(
    host: impl AsRef<str>,
    port: u16,
    extra_allowed_hosts: &[String],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let config = XbergMcp::discover_config()?;
    start_mcp_server_http_with_config(host, port, config, extra_allowed_hosts).await
}

/// Start MCP HTTP server with custom extraction config.
///
/// This variant allows specifying a custom extraction configuration
/// while using HTTP Stream transport.
///
/// # Arguments
///
/// * `host` - Host to bind to (e.g., "127.0.0.1" or "0.0.0.0")
/// * `port` - Port number (e.g., 8001)
/// * `config` - Custom extraction configuration
/// * `extra_allowed_hosts` - Additional `Host` header values to accept, on top of rmcp's
///   loopback-only default (`localhost`, `127.0.0.1`, `::1`). Needed when the server runs
///   behind a reverse proxy or ingress that forwards a different hostname. Pass an empty
///   slice to keep the default loopback-only behavior.
///
/// # Example
///
/// ```no_run
/// use xberg::mcp::start_mcp_server_http_with_config;
/// use xberg::ExtractionConfig;
///
/// #[tokio::main]
/// async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
///     let config = ExtractionConfig::default();
///     start_mcp_server_http_with_config("127.0.0.1", 8001, config, &[]).await?;
///     Ok(())
/// }
/// ```
#[cfg(feature = "mcp-http")]
#[cfg_attr(alef, alef(skip))]
pub async fn start_mcp_server_http_with_config(
    host: impl AsRef<str>,
    port: u16,
    config: ExtractionConfig,
    extra_allowed_hosts: &[String],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let settings = McpConfig {
        allowed_hosts: extra_allowed_hosts.to_vec(),
        ..McpConfig::from_env()
    };
    start_mcp_server_http_with_settings(host, port, config, settings).await
}

/// Start the MCP HTTP server with an extraction config and MCP settings.
///
/// `settings.allowed_hosts` extends the loopback-only `Host` allowlist. `settings.roots` bounds
/// local paths once `settings.allow_local_uri_inputs` enables them; empty means the working
/// directory.
///
/// `/mcp` has the request limits and token of the REST API, read from the same variables. It also
/// accepts the admin token (`XBERG_ADMIN_TOKEN`), which `cache_clear` and `cache_warm` require. Each
/// extraction tool call is held to the request deadline and the concurrency limit.
///
/// # Errors
///
/// Returns an error if the host does not resolve, a size limit variable is invalid, the bind is
/// refused or the server fails.
#[cfg(feature = "mcp-http")]
#[cfg_attr(alef, alef(skip))]
pub async fn start_mcp_server_http_with_settings(
    host: impl AsRef<str>,
    port: u16,
    config: ExtractionConfig,
    settings: McpConfig,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut server = crate::ServerConfig::default();
    server.apply_mcp_http_env_overrides()?;
    let limits = HttpLimits::from_server(&server);
    let routes = mcp_http_routes(config, &settings, server.allow_caller_llm_env_credentials, &limits);

    let (addresses, router) = prepare_mcp_http(
        host.as_ref(),
        port,
        &crate::api::auth::ApiAuth::from_server(&server),
        routes,
        &limits,
    )?;

    let listener = tokio::net::TcpListener::bind(addresses.as_slice()).await?;

    #[cfg(feature = "api")]
    tracing::info!("Starting MCP HTTP server on http://{}", listener.local_addr()?);

    crate::api::serve_connections(
        listener,
        router,
        crate::api::HEADER_READ_TIMEOUT,
        crate::api::DRAIN_DEADLINE,
        crate::api::shutdown_signal(),
    )
    .await;

    Ok(())
}

/// The `/mcp` route: every session shares the tool slots of `limits` and has its deadline.
#[cfg(feature = "mcp-http")]
fn mcp_http_routes(
    config: ExtractionConfig,
    settings: &McpConfig,
    allow_llm_env: bool,
    limits: &HttpLimits,
) -> axum::Router {
    let roots = Roots::resolve(&settings.roots);
    let allow_local_paths = settings.allow_local_uri_inputs;
    let tool_slots = limits.tool_slots.clone();
    let call_slots = limits.call_slots.clone();
    let tool_timeout = limits.bounds.request_timeout;
    let max_inputs = limits.bounds.max_inputs;
    let http_service = StreamableHttpService::new(
        move || {
            let mut server = XbergMcp::build(config.clone(), roots.clone());
            server.max_inputs = max_inputs;
            Ok(server
                .for_http(allow_local_paths, allow_llm_env)
                .with_tool_bounds(tool_slots.clone(), tool_timeout)
                .with_call_slots(call_slots.clone()))
        },
        LocalSessionManager::default().into(),
        build_streamable_http_config(&settings.allowed_hosts, limits.size.max_request_body_bytes),
    );
    axum::Router::new().nest_service("/mcp", http_service)
}

/// The limits of the MCP HTTP transport, the ones the REST API applies.
#[cfg(feature = "mcp-http")]
struct HttpLimits {
    size: crate::api::ApiSizeLimits,
    bounds: crate::api::RequestBounds,
    /// `0` is unlimited.
    max_concurrent_requests: usize,
    /// Slots for running tools, as many as `max_concurrent_requests` and counted apart from them.
    tool_slots: Option<std::sync::Arc<Semaphore>>,
    /// Places for calls waiting for or holding a tool slot, [`CALLS_PER_TOOL_SLOT`] per slot.
    call_slots: Option<std::sync::Arc<Semaphore>>,
}

#[cfg(feature = "mcp-http")]
impl HttpLimits {
    fn from_server(server: &crate::ServerConfig) -> Self {
        Self::new(
            crate::api::ApiSizeLimits::new(server.max_request_body_bytes, server.max_multipart_field_bytes),
            crate::api::RequestBounds::from_server(server),
            crate::api::resolve_max_concurrent_requests(server),
        )
    }

    fn new(size: crate::api::ApiSizeLimits, bounds: crate::api::RequestBounds, max_concurrent_requests: usize) -> Self {
        let slots = |count: usize| (count > 0).then(|| std::sync::Arc::new(Semaphore::new(count)));
        let calls = max_concurrent_requests
            .saturating_mul(CALLS_PER_TOOL_SLOT)
            .min(Semaphore::MAX_PERMITS);
        Self {
            size,
            bounds,
            max_concurrent_requests,
            tool_slots: slots(max_concurrent_requests),
            call_slots: slots(calls),
        }
    }
}

/// Resolve the bind addresses, refuse an unauthenticated off-loopback bind, and put the MCP routes
/// behind the bearer check (`XBERG_API_TOKEN` or `XBERG_ADMIN_TOKEN`) and the request limits.
#[cfg(feature = "mcp-http")]
fn prepare_mcp_http(
    host: &str,
    port: u16,
    auth: &crate::api::auth::ApiAuth,
    router: axum::Router,
    limits: &HttpLimits,
) -> Result<(Vec<std::net::SocketAddr>, axum::Router), Box<dyn std::error::Error + Send + Sync>> {
    auth.validate()?;
    let addresses = auth.bind_addresses(host, port)?;
    let router = crate::api::harden_mcp_routes(
        router,
        auth,
        limits.size,
        limits.bounds,
        limits.max_concurrent_requests,
        TASK_ELIGIBLE_TOOLS,
    );
    Ok((addresses, router))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "mcp-http")]
    mod http_auth {
        use super::super::{HttpLimits, mcp_http_routes, prepare_mcp_http};
        use crate::ExtractionConfig;
        use crate::api::auth::ApiAuth;
        use crate::api::{ApiSizeLimits, RequestBounds};
        use crate::core::mcp_config::McpConfig;
        use axum::{
            Router,
            body::{Body, Bytes},
            http::{Request, StatusCode, header},
            response::Response,
            routing::{get, post},
        };
        use serde_json::{Value, json};
        use std::time::Duration;
        use tokio::sync::Semaphore;
        use tower::ServiceExt;

        const ADMIN: &str = "adm1n-token";

        fn limits() -> HttpLimits {
            HttpLimits::new(ApiSizeLimits::default(), RequestBounds::default(), 4)
        }

        /// The real `/mcp` service behind its limits, with one request slot, one tool slot and a
        /// 5 second deadline.
        fn mcp_app() -> (Router, std::sync::Arc<Semaphore>) {
            let bounds = RequestBounds {
                request_timeout: Some(Duration::from_secs(5)),
                ..RequestBounds::default()
            };
            let limits = HttpLimits::new(ApiSizeLimits::default(), bounds, 1);
            let routes = mcp_http_routes(ExtractionConfig::default(), &McpConfig::default(), false, &limits);
            let slots = limits.tool_slots.clone().expect("a limit of one");
            (admin_protected(None, routes, &limits), slots)
        }

        /// Send `message` with the admin token.
        async fn post_json(app: &Router, headers: &[(&str, &str)], message: Value) -> Response {
            let authorization = format!("Bearer {ADMIN}");
            let mut headers = headers.to_vec();
            headers.push(("authorization", &authorization));
            post_json_as_sent(app, &headers, message).await
        }

        /// Send `message` with `headers` only.
        async fn post_json_as_sent(app: &Router, headers: &[(&str, &str)], message: Value) -> Response {
            let mut request = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::HOST, "localhost")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream");
            for (name, value) in headers {
                request = request.header(*name, *value);
            }
            let request = request.body(Body::from(message.to_string())).unwrap();
            app.clone().oneshot(request).await.unwrap()
        }

        /// The last JSON-RPC message of an event stream.
        async fn last_message(response: Response) -> Value {
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            std::str::from_utf8(&body)
                .unwrap()
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .rfind(|data| !data.trim().is_empty())
                .map(|data| serde_json::from_str(data).expect("JSON-RPC"))
                .expect("a message")
        }

        /// Open a session that declares `capabilities`, and return its id.
        async fn open_session(app: &Router, capabilities: Value) -> String {
            let initialize = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": capabilities,
                "clientInfo": {"name": "test", "version": "1"},
            }});
            let response = post_json(app, &[], initialize).await;
            let session = response.headers()["mcp-session-id"].to_str().unwrap().to_owned();
            last_message(response).await;
            let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
            let response = post_json(app, &[("mcp-session-id", &session)], initialized).await;
            assert_eq!(response.status(), StatusCode::ACCEPTED);
            session
        }

        async fn session_request(app: &Router, session: &str, method: &str, params: Value) -> Response {
            let message = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
            post_json(app, &[("mcp-session-id", session)], message).await
        }

        /// A request of the sessionless lifecycle, which names its protocol version in `_meta`.
        async fn per_request(app: &Router, method: &str, mut params: Value) -> Response {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
            });
            let name = params["name"].as_str().map(str::to_owned);
            let mut headers = vec![("mcp-protocol-version", "2026-07-28"), ("mcp-method", method)];
            if let Some(name) = &name {
                headers.push(("mcp-name", name));
            }
            post_json(
                app,
                &headers,
                json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}),
            )
            .await
        }

        /// The answer to `params` on the `/mcp` routes built from `settings` and `max_inputs`.
        async fn call_tool(settings: &McpConfig, max_inputs: Option<usize>, params: Value) -> Value {
            let bounds = RequestBounds {
                max_inputs,
                ..RequestBounds::default()
            };
            let limits = HttpLimits::new(ApiSizeLimits::default(), bounds, 1);
            let config = ExtractionConfig {
                use_cache: false,
                ..ExtractionConfig::default()
            };
            let app = protected(None, mcp_http_routes(config, settings, false, &limits), &limits);
            let session = open_session(&app, json!({})).await;
            last_message(session_request(&app, &session, "tools/call", params).await).await
        }

        #[tokio::test]
        async fn mcp_http_reads_local_paths_only_when_the_settings_allow_them() {
            let directory = tempfile::tempdir().expect("tempdir");
            let path = directory.path().join("note.txt");
            std::fs::write(&path, "hello").expect("write input");
            let call = json!({"name": "extract", "arguments": {"input": {"kind": "uri", "uri": path}}});
            let closed = McpConfig {
                roots: vec![directory.path().to_path_buf()],
                ..McpConfig::default()
            };
            let open = McpConfig {
                allow_local_uri_inputs: true,
                ..closed.clone()
            };

            let refused = call_tool(&closed, None, call.clone()).await;
            let read = call_tool(&open, None, call).await;

            assert_eq!(refused["error"]["message"], super::super::LOCAL_URI_INPUTS_DISABLED);
            let text = read["result"]["content"][0]["text"].as_str().expect("a text block");
            let output: Value = serde_json::from_str(text).expect("the text block is JSON");
            assert_eq!(output["results"][0]["content"], "hello\n", "{read}");
        }

        #[tokio::test]
        async fn mcp_http_holds_a_batch_to_the_input_limit_of_the_server() {
            let input = json!({"kind": "bytes", "bytes": "aGk=", "mime_type": "text/plain"});
            let call = json!({"name": "extract_batch", "arguments": {"inputs": [input.clone(), input]}});

            let answer = call_tool(&McpConfig::default(), Some(1), call).await;

            assert_eq!(
                answer["error"]["message"],
                "Too many inputs: 2 exceeds the limit of 1 per request"
            );
        }

        fn extract_call() -> Value {
            json!({"name": "extract", "arguments": {
                "input": {"kind": "bytes", "bytes": "aGk=", "mime_type": "text/plain"},
            }})
        }

        /// A `cache_warm` call that is refused for its argument as soon as it runs, so no test
        /// downloads a model.
        fn refused_warm_call() -> Value {
            json!({"name": "cache_warm", "arguments": {"embedding_model": " "}})
        }

        const REFUSED_WARM: &str =
            "Field 'embedding_model' must not be empty. Omit the field or provide a valid preset name.";

        #[tokio::test(start_paused = true)]
        async fn mcp_http_shares_the_tool_slots_between_sessions() {
            let (app, slots) = mcp_app();
            let held = std::sync::Arc::clone(&slots).acquire_owned().await.unwrap();

            for _ in 0..2 {
                let session = open_session(&app, json!({})).await;
                let response = session_request(&app, &session, "tools/call", extract_call()).await;
                assert_eq!(
                    last_message(response).await["error"]["message"],
                    "server is busy; try again later"
                );
            }
            drop(held);
        }

        #[tokio::test(start_paused = true)]
        async fn mcp_http_starts_cache_warm_only_with_a_free_tool_slot() {
            let (app, slots) = mcp_app();
            let held = std::sync::Arc::clone(&slots).acquire_owned().await.unwrap();
            let plain = open_session(&app, json!({})).await;

            let response = session_request(&app, &plain, "tools/call", refused_warm_call()).await;
            let waiting = tokio::spawn(last_message(response));
            let tasks = json!({"extensions": {"io.modelcontextprotocol/tasks": {}}});
            let tasked = open_session(&app, tasks).await;
            let response = session_request(&app, &tasked, "tools/call", refused_warm_call()).await;
            let task_id = last_message(response).await["result"]["taskId"].clone();
            tokio::time::sleep(Duration::from_secs(60)).await;

            assert!(!waiting.is_finished(), "cache_warm ran without a tool slot");
            let response = session_request(&app, &tasked, "tasks/get", json!({"taskId": task_id.clone()})).await;
            assert_eq!(last_message(response).await["result"]["status"], "working");

            drop(held);
            assert_eq!(waiting.await.unwrap()["error"]["message"], REFUSED_WARM);
            tokio::time::sleep(Duration::from_secs(1)).await;
            let response = session_request(&app, &tasked, "tasks/get", json!({"taskId": task_id})).await;
            let task = last_message(response).await;
            assert_eq!(task["result"]["status"], "failed");
            assert_eq!(task["result"]["error"]["message"], REFUSED_WARM);
        }

        #[tokio::test(start_paused = true)]
        async fn mcp_http_answers_busy_to_a_call_over_the_waiting_limit() {
            let (app, slots) = mcp_app();
            let held = std::sync::Arc::clone(&slots).acquire_owned().await.unwrap();
            let tasks = json!({"extensions": {"io.modelcontextprotocol/tasks": {}}});
            let plain = open_session(&app, json!({})).await;
            let tasked = open_session(&app, tasks).await;

            let response = session_request(&app, &plain, "tools/call", refused_warm_call()).await;
            let waiting = tokio::spawn(last_message(response));
            let response = session_request(&app, &tasked, "tools/call", refused_warm_call()).await;
            let task_id = last_message(response).await["result"]["taskId"].clone();
            tokio::time::sleep(Duration::from_secs(1)).await;

            let other = open_session(&app, json!({})).await;
            for (session, call) in [
                (&other, refused_warm_call()),
                (&other, extract_call()),
                (&tasked, refused_warm_call()),
                (&tasked, extract_call()),
            ] {
                let response = session_request(&app, session, "tools/call", call).await;
                let message = tokio::time::timeout(Duration::from_secs(1), last_message(response))
                    .await
                    .expect("a call over the limit is answered at once");
                assert_eq!(message["error"]["message"], "server is busy; try again later");
            }

            drop(held);
            assert_eq!(waiting.await.unwrap()["error"]["message"], REFUSED_WARM);
            tokio::time::sleep(Duration::from_secs(1)).await;
            let response = session_request(&app, &tasked, "tasks/get", json!({"taskId": task_id})).await;
            assert_eq!(last_message(response).await["result"]["status"], "failed");
            // Both places are free again, so two more calls are taken.
            let _held = std::sync::Arc::clone(&slots).acquire_owned().await.unwrap();
            for _ in 0..2 {
                let response = session_request(&app, &tasked, "tools/call", refused_warm_call()).await;
                assert_eq!(last_message(response).await["result"]["status"], "working");
            }
        }

        #[tokio::test]
        async fn mcp_http_stops_waiting_for_a_slot_when_cache_warm_is_cancelled() {
            let (app, slots) = mcp_app();
            let _held = std::sync::Arc::clone(&slots).acquire_owned().await.unwrap();
            let session = open_session(&app, json!({})).await;
            // A queued call holds its own handle to the semaphore.
            let idle = std::sync::Arc::strong_count(&slots);
            let handles = |count: usize| {
                let slots = &slots;
                tokio::time::timeout(Duration::from_secs(5), async move {
                    while std::sync::Arc::strong_count(slots) != count {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
            };

            let _pending = session_request(&app, &session, "tools/call", refused_warm_call()).await;
            handles(idle + 1).await.expect("the call queues for the tool slot");
            let cancel = json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 1}});
            post_json(&app, &[("mcp-session-id", &session)], cancel).await;

            handles(idle).await.expect("the cancelled call leaves the queue");
        }

        #[tokio::test(start_paused = true)]
        async fn mcp_http_answers_a_per_request_extract_with_the_tool_error() {
            let (app, slots) = mcp_app();
            let _held = std::sync::Arc::clone(&slots).acquire_owned().await.unwrap();

            let response = per_request(&app, "tools/call", extract_call()).await;

            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                last_message(response).await,
                json!({"jsonrpc": "2.0", "id": 1, "error": {
                    "code": -32603,
                    "message": "server is busy; try again later",
                }})
            );
        }

        #[tokio::test(start_paused = true)]
        async fn mcp_http_keeps_a_per_request_cache_warm_past_the_deadline_without_a_request_slot() {
            let (app, slots) = mcp_app();
            let held = std::sync::Arc::clone(&slots).acquire_owned().await.unwrap();
            let warm = {
                let app = app.clone();
                tokio::spawn(async move { per_request(&app, "tools/call", refused_warm_call()).await })
            };
            tokio::time::sleep(Duration::from_secs(60)).await;
            assert!(!warm.is_finished(), "cache_warm has no deadline");

            let listed = per_request(&app, "tools/list", json!({})).await;
            assert_eq!(listed.status(), StatusCode::OK);

            drop(held);
            let response = warm.await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(last_message(response).await["error"]["message"], REFUSED_WARM);
        }

        #[tokio::test(start_paused = true)]
        async fn mcp_http_answers_504_to_a_body_that_does_not_end() {
            let (app, _slots) = mcp_app();
            let body = Body::from_stream(futures::stream::pending::<Result<Vec<u8>, std::convert::Infallible>>());
            let request = Request::builder().method("POST").uri("/mcp").body(body).unwrap();

            let response = app.oneshot(request).await.unwrap();

            assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
        }

        fn protected(token: Option<&str>, routes: Router, limits: &HttpLimits) -> Router {
            let auth = ApiAuth::new(token, false);
            prepare_mcp_http("127.0.0.1", 0, &auth, routes, limits).unwrap().1
        }

        fn admin_protected(token: Option<&str>, routes: Router, limits: &HttpLimits) -> Router {
            let auth = ApiAuth::new(token, false).with_admin_token(Some(ADMIN));
            prepare_mcp_http("127.0.0.1", 0, &auth, routes, limits).unwrap().1
        }

        /// The answer to a `tools/call` sent with `credential` alone, in a session of its own.
        async fn call_with(app: &Router, credential: Option<&str>, params: Value, tasks: bool) -> Value {
            let capabilities = if tasks {
                json!({"extensions": {"io.modelcontextprotocol/tasks": {}}})
            } else {
                json!({})
            };
            let session = open_session(app, capabilities).await;
            let mut headers = vec![("mcp-session-id", session.as_str())];
            let authorization = credential.map(|token| format!("Bearer {token}"));
            if let Some(authorization) = &authorization {
                headers.push(("authorization", authorization));
            }
            let message = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params});
            last_message(post_json_as_sent(app, &headers, message).await).await
        }

        #[tokio::test]
        async fn mcp_http_changes_the_cache_only_for_the_admin_token() {
            let limits = limits();
            let routes = mcp_http_routes(ExtractionConfig::default(), &McpConfig::default(), false, &limits);
            let app = admin_protected(Some("api-token"), routes, &limits);
            let clear = json!({"name": "cache_clear", "arguments": {}});

            for tasks in [false, true] {
                for params in [clear.clone(), refused_warm_call()] {
                    // The session is opened with the admin token, so each call is judged by its own.
                    let answer = call_with(&app, Some("api-token"), params, tasks).await;
                    assert_eq!(answer["error"]["message"], "admin token required", "tasks: {tasks}");
                }
            }
            let admitted = call_with(&app, Some(ADMIN), refused_warm_call(), false).await;
            assert_eq!(admitted["error"]["message"], REFUSED_WARM);
            let version = call_with(
                &app,
                Some("api-token"),
                json!({"name": "get_version", "arguments": {}}),
                false,
            )
            .await;
            assert!(version["error"].is_null(), "{version}");
        }

        #[tokio::test]
        async fn mcp_http_without_tokens_refuses_cache_changes() {
            let limits = limits();
            let routes = mcp_http_routes(ExtractionConfig::default(), &McpConfig::default(), false, &limits);
            let app = protected(None, routes, &limits);

            let answer = call_with(&app, None, json!({"name": "cache_clear", "arguments": {}}), false).await;

            assert_eq!(answer["error"]["message"], "admin token required");
        }

        fn inner() -> Router {
            Router::new().route("/mcp", get(|| async { "ok" }))
        }

        async fn status(router: Router, authorization: Option<&str>) -> StatusCode {
            let mut request = Request::builder().uri("/mcp");
            if let Some(value) = authorization {
                request = request.header(header::AUTHORIZATION, value);
            }
            router
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap()
                .status()
        }

        #[tokio::test]
        async fn mcp_http_requires_the_token_when_set() {
            let router = protected(Some("tok"), inner(), &limits());
            assert_eq!(status(router.clone(), None).await, StatusCode::UNAUTHORIZED);
            assert_eq!(
                status(router.clone(), Some("Bearer nope")).await,
                StatusCode::UNAUTHORIZED
            );
            assert_eq!(status(router, Some("Bearer tok")).await, StatusCode::OK);
        }

        #[tokio::test]
        async fn mcp_http_on_loopback_without_token_is_open() {
            let router = protected(None, inner(), &limits());
            assert_eq!(status(router, None).await, StatusCode::OK);
        }

        #[test]
        fn mcp_http_refuses_off_loopback_without_token() {
            let bind = |auth: ApiAuth| prepare_mcp_http("0.0.0.0", 8001, &auth, inner(), &limits());
            let err = bind(ApiAuth::new(None, false)).unwrap_err().to_string();
            assert!(err.contains("XBERG_API_TOKEN"), "{err}");
            assert!(bind(ApiAuth::new(Some("t"), false)).is_ok());
            assert!(bind(ApiAuth::new(None, true)).is_ok());
        }

        #[tokio::test]
        async fn mcp_http_answers_413_to_a_body_over_the_limit() {
            let limits = HttpLimits {
                size: ApiSizeLimits::new(64, 64),
                ..limits()
            };
            let router = protected(
                None,
                Router::new().route("/mcp", post(|_body: Bytes| async { "ok" })),
                &limits,
            );

            for (length, expected) in [(64, StatusCode::OK), (65, StatusCode::PAYLOAD_TOO_LARGE)] {
                let request = Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::CONTENT_LENGTH, length)
                    .body(Body::from(vec![b'x'; length]))
                    .unwrap();
                let response = router.clone().oneshot(request).await.unwrap();
                assert_eq!(response.status(), expected, "{length} byte body");
            }
        }

        #[tokio::test(start_paused = true)]
        async fn mcp_http_answers_504_to_a_request_past_the_deadline() {
            let limits = HttpLimits {
                bounds: RequestBounds {
                    request_timeout: Some(Duration::from_millis(100)),
                    ..RequestBounds::default()
                },
                ..limits()
            };
            let routes = Router::new().route("/mcp", get(std::future::pending::<&'static str>));
            let router = protected(None, routes, &limits);

            assert_eq!(status(router, None).await, StatusCode::GATEWAY_TIMEOUT);
        }

        #[tokio::test]
        async fn mcp_http_checks_the_token_before_waiting_for_a_slot() {
            let limits = HttpLimits {
                max_concurrent_requests: 1,
                ..limits()
            };
            let entered = std::sync::Arc::new(tokio::sync::Notify::new());
            let routes = {
                let entered = std::sync::Arc::clone(&entered);
                Router::new().route(
                    "/mcp",
                    get(move || {
                        let entered = std::sync::Arc::clone(&entered);
                        async move {
                            entered.notify_one();
                            std::future::pending::<()>().await;
                        }
                    }),
                )
            };
            let router = protected(Some("tok"), routes, &limits);
            let holder = tokio::spawn(status(router.clone(), Some("Bearer tok")));
            entered.notified().await;

            let refused = tokio::time::timeout(Duration::from_secs(5), status(router, None))
                .await
                .expect("a request without the token must not wait for a slot");

            assert_eq!(refused, StatusCode::UNAUTHORIZED);
            holder.abort();
        }

        #[tokio::test]
        async fn mcp_http_leaves_event_streams_uncompressed_and_allows_no_origin() {
            let routes = Router::new().route(
                "/mcp",
                get(|| async { ([(header::CONTENT_TYPE, "text/event-stream")], "data: x\n\n".repeat(64)) }),
            );
            let request = Request::builder()
                .uri("/mcp")
                .header(header::ACCEPT_ENCODING, "gzip")
                .header(header::ORIGIN, "https://example.com")
                .body(Body::empty())
                .unwrap();

            let response = protected(None, routes, &limits()).oneshot(request).await.unwrap();

            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers().get(header::CONTENT_ENCODING), None);
            assert_eq!(response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN), None);
        }
    }

    /// An HTTP-transport server with one tool slot, already taken.
    fn server_without_a_free_slot(timeout: std::time::Duration) -> XbergMcp {
        XbergMcp::with_config(ExtractionConfig::default())
            .for_http(false, false)
            .with_tool_bounds(Some(std::sync::Arc::new(Semaphore::new(0))), Some(timeout))
    }

    #[tokio::test(start_paused = true)]
    async fn should_answer_busy_when_no_tool_slot_frees_before_the_deadline() {
        let server = server_without_a_free_slot(std::time::Duration::from_secs(5));
        let input = serde_json::json!({"kind": "bytes", "bytes": "aGk=", "mime_type": "text/plain"});

        let single = serde_json::from_value(serde_json::json!({ "input": input.clone() })).unwrap();
        let batch = serde_json::from_value(serde_json::json!({ "inputs": [input] })).unwrap();

        let single = server.extract(Parameters(single)).await.unwrap_err();
        let batch = server.extract_batch(Parameters(batch)).await.unwrap_err();

        assert_eq!(single.message, "server is busy; try again later");
        assert_eq!(batch.message, "server is busy; try again later");
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_the_tool_slot_until_the_timed_out_work_stops() {
        let slots = std::sync::Arc::new(Semaphore::new(1));
        let server = XbergMcp::with_config(ExtractionConfig::default()).with_tool_bounds(
            Some(std::sync::Arc::clone(&slots)),
            Some(std::time::Duration::from_secs(5)),
        );
        let release = std::sync::Arc::new(tokio::sync::Notify::new());
        let work = {
            let release = std::sync::Arc::clone(&release);
            async move { release.notified().await }
        };

        let error = server.run_extraction(work).await.unwrap_err();

        assert_eq!(error.message, "request timed out after 5 seconds");
        assert_eq!(slots.available_permits(), 0);
        release.notify_one();
        let _regained = slots.acquire().await.unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn warm_up_work_leaves_the_async_worker_free() {
        let (release, released) = std::sync::mpsc::channel::<()>();
        let other_task = tokio::spawn(async move { release.send(()) });

        let outcome = run_blocking_warm(move || Ok(released.recv_timeout(std::time::Duration::from_secs(5)))).await;

        assert!(matches!(outcome, Ok(Ok(()))));
        other_task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn test_tool_router_has_routes() {
        let router = XbergMcp::tool_router();
        assert!(router.has_route("extract"));
        assert!(router.has_route("extract_batch"));
        assert!(router.has_route("detect_mime_type"));
        assert!(router.has_route("list_formats"));
        assert!(router.has_route("cache_stats"));
        assert!(router.has_route("cache_clear"));
        assert!(router.has_route("get_version"));
        assert!(router.has_route("cache_manifest"));
        assert!(router.has_route("cache_warm"));
    }

    #[test]
    fn test_server_info() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let info = server.get_info();

        assert_eq!(info.server_info.name, "xberg-mcp");
        assert_eq!(info.server_info.version, env!("CARGO_PKG_VERSION"));
        assert!(info.capabilities.tools.is_some());
    }

    #[test]
    fn test_with_config_stores_provided_config() {
        let custom_config = ExtractionConfig {
            ocr_mode: crate::OcrMode::Force,
            use_cache: false,
            ..Default::default()
        };

        let server = XbergMcp::with_config(custom_config);

        assert!(server.default_config.ocr_mode.forces_all());
        assert!(!server.default_config.use_cache);
    }

    #[test]
    fn should_reject_llm_transport_config_in_mcp_per_input_override() {
        let value = serde_json::json!({
            "kind": "bytes",
            "bytes": [115, 97, 102, 101],
            "mime_type": "text/plain",
            "config": {
                "summarization": {
                    "llm": {"model": "openai/gpt-4o-mini", "api_key": "must-not-leak"}
                }
            }
        });

        let error =
            parse_extract_input(value, &ExtractionConfig::default()).expect_err("caller credential must be rejected");

        assert_eq!(
            error.message,
            "Caller extraction config may not set summarization.llm.api_key"
        );
        assert!(
            !error.message.contains("must-not-leak"),
            "rejection must not include caller-controlled values"
        );
    }

    #[test]
    fn should_reject_redaction_llm_transport_config_in_mcp_per_input_override() {
        let value = serde_json::json!({
            "kind": "bytes",
            "bytes": [115, 97, 102, 101],
            "mime_type": "text/plain",
            "config": {
                "redaction": {
                    "ner": {
                        "backend": "llm",
                        "llm": {"model": "openai/gpt-4o-mini", "api_key": "must-not-leak"}
                    }
                }
            }
        });

        let error =
            parse_extract_input(value, &ExtractionConfig::default()).expect_err("caller credential must be rejected");

        assert_eq!(
            error.message,
            "Caller extraction config may not set redaction.ner.llm.api_key"
        );
        assert!(
            !error.message.contains("must-not-leak"),
            "rejection must not include caller-controlled values"
        );
    }

    #[test]
    #[cfg(all(feature = "redaction", feature = "ner"))]
    fn should_reject_mcp_http_redaction_llm_stage_that_would_use_server_env_credentials() {
        let server = XbergMcp::with_config(ExtractionConfig::default()).for_http(false, false);
        let config = serde_json::json!({
            "redaction": {"ner": {"backend": "llm", "llm": {"model": "openai/gpt-4o-mini"}}}
        });
        let expected = "Caller extraction config may not use the server's \
             LLM credentials for redaction.ner.llm; the server operator must set \
             XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS=1 to allow it";

        let error = server
            .request_config(Some(config.clone()))
            .expect_err("a caller redaction LLM stage needs the operator's opt-in");
        assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        assert_eq!(error.message, expected);

        let input = serde_json::json!({
            "kind": "bytes",
            "bytes": [115, 97, 102, 101],
            "mime_type": "text/plain",
            "config": config
        });
        let input = parse_extract_input(input, &ExtractionConfig::default()).expect("input parses");
        let error = server
            .reject_remote_input_llm_stage(&input, &ExtractionConfig::default())
            .expect_err("a per-input redaction LLM stage needs the operator's opt-in");
        assert_eq!(error.message, expected);
    }

    fn vlm_stage_input() -> serde_json::Value {
        serde_json::json!({
            "kind": "bytes",
            "bytes": [115, 97, 102, 101],
            "mime_type": "text/plain",
            "config": {"ocr": {"vlm_config": {"model": "openai/gpt-4o-mini"}}}
        })
    }

    const VLM_ENV_CREDENTIALS_REJECTION: &str = "Caller extraction config may not use the server's \
         LLM credentials for ocr.vlm_config; the server operator must set \
         XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS=1 to allow it";

    #[test]
    fn should_reject_mcp_http_llm_stage_that_would_use_server_env_credentials() {
        let server = XbergMcp::with_config(ExtractionConfig::default()).for_http(false, false);
        let request_config = vlm_stage_input()["config"].clone();

        let error = server
            .request_config(Some(request_config))
            .expect_err("a caller LLM stage needs the operator's opt-in");
        assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        assert_eq!(error.message, VLM_ENV_CREDENTIALS_REJECTION);

        let input = parse_extract_input(vlm_stage_input(), &ExtractionConfig::default()).expect("input parses");
        let error = server
            .reject_remote_input_llm_stage(&input, &ExtractionConfig::default())
            .expect_err("a per-input LLM stage needs the operator's opt-in");
        assert_eq!(error.message, VLM_ENV_CREDENTIALS_REJECTION);
    }

    #[test]
    fn should_accept_operator_llm_stage_resent_unchanged_over_mcp_http() {
        let operator = ExtractionConfig {
            ocr: Some(crate::OcrConfig {
                vlm_config: Some(crate::LlmConfig {
                    model: "openai/gpt-4o-mini".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let server = XbergMcp::with_config(operator.clone()).for_http(false, false);

        let config = server
            .request_config(Some(vlm_stage_input()["config"].clone()))
            .expect("an unchanged operator stage needs no opt-in");
        let input = parse_extract_input(vlm_stage_input(), &config).expect("input parses");
        assert!(server.reject_remote_input_llm_stage(&input, &config).is_ok());
    }

    #[test]
    fn should_accept_caller_llm_stage_on_mcp_stdio() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let request_config = vlm_stage_input()["config"].clone();

        let config = server
            .request_config(Some(request_config))
            .expect("the stdio caller is the operator");
        assert_eq!(
            config.ocr.and_then(|ocr| ocr.vlm_config).map(|llm| llm.model),
            Some("openai/gpt-4o-mini".to_string())
        );

        let input =
            parse_extract_input(vlm_stage_input(), &ExtractionConfig::default()).expect("per-input stage parses");
        assert!(
            server
                .reject_remote_input_llm_stage(&input, &ExtractionConfig::default())
                .is_ok()
        );
        assert!(input.config.and_then(|config| config.ocr).is_some());
    }

    #[test]
    #[cfg(feature = "url-config-types")]
    fn should_preserve_operator_crawl_egress_in_mcp_per_input_override() {
        let mut operator = ExtractionConfig::default();
        operator.url.crawl.browser.endpoint = Some("ws://operator-browser.internal/devtools".to_string());
        operator.url.crawl.browser.session_affinity = false;
        operator.url.crawl.document_output_dir = Some("/operator/documents".into());
        operator.url.crawl.warc_output = Some("/operator/archive.warc".into());
        operator.url.crawl.max_depth = Some(10);
        let value = serde_json::json!({
            "kind": "bytes",
            "bytes": [115, 97, 102, 101],
            "mime_type": "text/plain",
            "config": {"url": {"crawl": {
                "max_depth": 3,
                "custom_headers": {"x-caller-input": "input-value"}
            }}}
        });

        let input = parse_extract_input(value, &operator).expect("caller-owned crawl options must remain valid");
        let crawl = &input
            .config
            .as_ref()
            .expect("per-input config is present")
            .url
            .as_ref()
            .expect("URL config is present")
            .crawl;

        assert_eq!(crawl.browser.endpoint, operator.url.crawl.browser.endpoint);
        assert_eq!(
            crawl.browser.session_affinity,
            operator.url.crawl.browser.session_affinity
        );
        assert_eq!(crawl.document_output_dir, operator.url.crawl.document_output_dir);
        assert_eq!(crawl.warc_output, operator.url.crawl.warc_output);
        assert_eq!(crawl.max_depth, Some(3));
        assert_eq!(
            crawl.custom_headers.get("x-caller-input").map(String::as_str),
            Some("input-value")
        );
    }

    #[test]
    #[cfg(feature = "html")]
    fn mcp_preserves_omitted_per_input_html_settings() {
        use crate::core::config::{HtmlOutputConfig, HtmlTheme};
        use crate::mcp::format::build_config;

        let operator = ExtractionConfig {
            html_output: Some(HtmlOutputConfig {
                theme: HtmlTheme::Dark,
                class_prefix: "operator-".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let effective = build_config(
            &operator,
            Some(serde_json::json!({"html_output": {"class_prefix": "request-"}})),
        )
        .unwrap();
        let input = parse_extract_input(
            serde_json::json!({"kind": "bytes", "bytes": [65], "config": {"html_output": {"embed_css": false}}}),
            &effective,
        )
        .unwrap();

        let html = input.config.unwrap().html_output.unwrap();
        assert_eq!(html.theme, HtmlTheme::Dark);
        assert_eq!(html.class_prefix, "request-");
        assert!(!html.embed_css);
    }

    #[test]
    fn should_merge_a_per_input_section_over_the_request_config() {
        let operator: ExtractionConfig =
            serde_json::from_value(serde_json::json!({"chunking": {"max_size": 1024, "overlap": 100}})).unwrap();

        let input = parse_extract_input(
            serde_json::json!({"kind": "bytes", "bytes": [65], "config": {"chunking": {"overlap": 50}}}),
            &operator,
        )
        .unwrap();

        let chunking = input.config.unwrap().chunking.unwrap();
        assert_eq!((chunking.max_size, chunking.overlap), (1024, 50));
    }

    #[test]
    fn should_explain_a_per_input_tessdata_model_and_drop_a_restated_one() {
        let input = |model: &str| {
            serde_json::json!({
                "kind": "bytes",
                "bytes": [115, 97, 102, 101],
                "mime_type": "text/plain",
                "config": {"tessdata_model": model}
            })
        };

        let error = parse_extract_input(input("best"), &ExtractionConfig::default())
            .expect_err("a per-input set that differs must be rejected");
        assert!(error.message.contains("tessdata_model"), "{}", error.message);
        assert!(
            !error.message.contains("unknown field"),
            "the message must say why: {}",
            error.message
        );
        parse_extract_input(input("fast"), &ExtractionConfig::default()).expect("a restated set is ignored");
    }

    #[test]
    fn should_reject_server_css_file_in_mcp_per_input_override() {
        let value = serde_json::json!({
            "kind": "bytes",
            "bytes": [115, 97, 102, 101],
            "mime_type": "text/plain",
            "config": {"html_output": {"css_file": "/proc/self/environ"}}
        });

        let error =
            parse_extract_input(value, &ExtractionConfig::default()).expect_err("server css_file must be rejected");

        assert_eq!(
            error.message,
            "Caller extraction config may not set html_output.css_file"
        );
    }

    #[test]
    fn should_cap_mcp_per_input_timeout_at_request_timeout() {
        let request = ExtractionConfig {
            extraction_timeout_secs: 30,
            ..Default::default()
        };
        let input_with_timeout = |timeout: u64| {
            serde_json::json!({
                "kind": "bytes",
                "bytes": [115, 97, 102, 101],
                "mime_type": "text/plain",
                "config": {"extraction_timeout_secs": timeout}
            })
        };

        let raised = parse_extract_input(input_with_timeout(86_400), &request).expect("timeout override parses");
        assert_eq!(
            raised
                .config
                .expect("per-input config is present")
                .extraction_timeout_secs,
            Some(30)
        );

        let lowered = parse_extract_input(input_with_timeout(5), &request).expect("timeout override parses");
        assert_eq!(
            lowered
                .config
                .expect("per-input config is present")
                .extraction_timeout_secs,
            Some(5)
        );
    }

    #[test]
    fn should_keep_request_url_restrictions_in_mcp_per_input_override() {
        let mut request = ExtractionConfig::default();
        request.url.allow_local_file_inputs = false;
        request.url.allow_file_uris = false;
        request.url.max_total_urls = Some(10);
        let value = serde_json::json!({
            "kind": "bytes",
            "bytes": [115, 97, 102, 101],
            "mime_type": "text/plain",
            "config": {"url": {
                "allow_local_file_inputs": true,
                "allow_file_uris": true,
                "max_total_urls": null
            }}
        });

        let input = parse_extract_input(value, &request).expect("URL override parses");
        let url = input
            .config
            .expect("per-input config is present")
            .url
            .expect("URL override is present");

        assert!(!url.allow_local_file_inputs);
        assert!(!url.allow_file_uris);
        assert_eq!(url.max_total_urls, Some(10));
    }

    #[test]
    fn test_new_creates_server_with_default_config() {
        let server = XbergMcp::new();
        assert!(server.is_ok());
    }

    #[test]
    fn test_default_creates_server_without_panic() {
        let server = XbergMcp::default();
        let info = server.get_info();
        assert_eq!(info.server_info.name, "xberg-mcp");
    }

    #[test]
    fn test_server_info_has_correct_fields() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let info = server.get_info();

        assert_eq!(info.server_info.name, "xberg-mcp");
        assert_eq!(
            info.server_info.title,
            Some("Xberg Document Intelligence MCP Server".to_string())
        );
        assert_eq!(info.server_info.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(info.server_info.website_url, Some("https://docs.xberg.io".to_string()));
        assert!(info.instructions.is_some());
        assert!(info.capabilities.tools.is_some());
    }

    #[test]
    fn test_mcp_server_info_protocol_version() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let info = server.get_info();

        assert_eq!(info.protocol_version, ProtocolVersion::default());
    }

    #[test]
    fn test_mcp_server_info_has_all_required_fields() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let info = server.get_info();

        assert!(!info.server_info.name.is_empty());
        assert!(!info.server_info.version.is_empty());

        assert!(info.server_info.title.is_some());
        assert!(info.server_info.website_url.is_some());
        assert!(info.instructions.is_some());
    }

    #[test]
    fn test_mcp_server_capabilities_declares_tools() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let info = server.get_info();

        assert!(info.capabilities.tools.is_some());
    }

    #[test]
    fn test_mcp_server_name_follows_convention() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let info = server.get_info();

        assert_eq!(info.server_info.name, "xberg-mcp");
        assert!(!info.server_info.name.contains('_'));
        assert!(!info.server_info.name.contains(' '));
    }

    #[test]
    fn test_mcp_version_matches_cargo_version() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let info = server.get_info();

        assert_eq!(info.server_info.version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn test_mcp_instructions_are_helpful() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let info = server.get_info();

        let instructions = info.instructions.expect("Instructions should be present");

        assert!(instructions.contains("extract") || instructions.contains("Extract"));
        assert!(instructions.contains("OCR") || instructions.contains("ocr"));
        assert!(instructions.contains("document"));
    }

    #[test]
    fn the_configs_the_instructions_name_are_accepted_by_the_tools() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let instructions = server.get_info().instructions.expect("instructions");

        let modes: Vec<_> = instructions
            .split("config=")
            .skip(1)
            .map(|rest| {
                let config = serde_json::Deserializer::from_str(rest)
                    .into_iter::<serde_json::Value>()
                    .next()
                    .expect("a config follows")
                    .expect("the config is JSON");
                super::super::format::build_config(&server.default_config, Some(config))
                    .expect("the tools accept the config")
                    .ocr_mode
            })
            .collect();

        assert_eq!(modes, [crate::OcrMode::Force, crate::OcrMode::Disabled]);
    }

    #[tokio::test]
    async fn test_all_tools_are_registered() {
        let router = XbergMcp::tool_router();

        let expected_tools = vec![
            "extract",
            "extract_batch",
            "detect_mime_type",
            "list_formats",
            "cache_stats",
            "cache_clear",
            "get_version",
            "cache_manifest",
            "cache_warm",
        ];

        for tool_name in expected_tools.iter() {
            assert!(router.has_route(tool_name), "Tool '{}' should be registered", tool_name);
        }
    }

    #[tokio::test]
    async fn test_tool_count_is_correct() {
        let router = XbergMcp::tool_router();
        let tools = router.list_all();

        assert_eq!(tools.len(), 9, "Expected 9 tools, found {}", tools.len());
    }

    #[tokio::test]
    async fn test_tools_have_descriptions() {
        let router = XbergMcp::tool_router();
        let tools = router.list_all();

        for tool in tools {
            assert!(
                tool.description.is_some(),
                "Tool '{}' should have a description",
                tool.name
            );
            let desc = tool.description.as_ref().unwrap();
            assert!(!desc.is_empty(), "Tool '{}' description should not be empty", tool.name);
        }
    }

    #[tokio::test]
    async fn test_tool_annotations_reflect_behavior() {
        let router = XbergMcp::tool_router();
        let tools = router.list_all();

        let annotations_for = |name: &str| {
            tools
                .iter()
                .find(|t| t.name == name)
                .unwrap_or_else(|| panic!("tool '{name}' should exist"))
                .annotations
                .clone()
                .unwrap_or_else(|| panic!("tool '{name}' should have annotations"))
        };

        for name in [
            "detect_mime_type",
            "cache_stats",
            "list_formats",
            "get_version",
            "cache_manifest",
        ] {
            let a = annotations_for(name);
            assert_eq!(a.read_only_hint, Some(true), "{name} should be read-only");
            assert_eq!(a.idempotent_hint, Some(true), "{name} should be idempotent");
            assert_ne!(a.open_world_hint, Some(true), "{name} should be closed-world");
        }

        for name in ["extract", "extract_batch"] {
            let a = annotations_for(name);
            assert_eq!(
                a.read_only_hint,
                Some(false),
                "{name} writes the cache and may download models"
            );
            assert_eq!(a.idempotent_hint, Some(true), "{name} should be idempotent");
            assert_eq!(a.open_world_hint, Some(true), "{name} may fetch URLs");
        }

        let clear = annotations_for("cache_clear");
        assert_eq!(
            clear.read_only_hint,
            Some(false),
            "cache_clear modifies the environment"
        );
        assert_eq!(clear.destructive_hint, Some(true), "cache_clear is destructive");

        let warm = annotations_for("cache_warm");
        assert_eq!(warm.read_only_hint, Some(false), "cache_warm writes the cache");
        assert_eq!(
            warm.destructive_hint,
            Some(false),
            "cache_warm is additive, not destructive"
        );
        assert_eq!(warm.open_world_hint, Some(true), "cache_warm fetches from HuggingFace");
    }

    #[tokio::test]
    async fn test_extract_tool_has_correct_schema() {
        let router = XbergMcp::tool_router();
        let tools = router.list_all();

        let extract_tool = tools
            .iter()
            .find(|t| t.name == "extract")
            .expect("extract tool should exist");

        assert!(extract_tool.description.is_some());

        assert!(!extract_tool.input_schema.is_empty());
    }

    #[tokio::test]
    async fn test_all_tools_have_input_schemas() {
        let router = XbergMcp::tool_router();
        let tools = router.list_all();

        for tool in tools {
            assert!(
                !tool.input_schema.is_empty(),
                "Tool '{}' should have an input schema with fields",
                tool.name
            );
        }
    }

    #[test]
    fn test_server_creation_with_custom_config() {
        let custom_config = ExtractionConfig {
            ocr_mode: crate::OcrMode::Force,
            use_cache: false,
            ocr: Some(crate::OcrConfig {
                backend: "tesseract".to_string(),
                language: vec!["spa".to_string()],
                ..Default::default()
            }),
            ..Default::default()
        };

        let server = XbergMcp::with_config(custom_config.clone());

        assert_eq!(
            server.default_config.ocr_mode.forces_all(),
            custom_config.ocr_mode.forces_all()
        );
        assert_eq!(server.default_config.use_cache, custom_config.use_cache);
    }

    #[test]
    fn test_server_clone_preserves_config() {
        let custom_config = ExtractionConfig {
            ocr_mode: crate::OcrMode::Force,
            ..Default::default()
        };

        let server1 = XbergMcp::with_config(custom_config);
        let server2 = server1.clone();

        assert_eq!(
            server1.default_config.ocr_mode.forces_all(),
            server2.default_config.ocr_mode.forces_all()
        );
    }

    #[tokio::test]
    async fn test_server_is_thread_safe() {
        let server = XbergMcp::with_config(ExtractionConfig::default());

        let server1 = server.clone();
        let server2 = server.clone();

        let handle1 = tokio::spawn(async move { server1.get_info() });

        let handle2 = tokio::spawn(async move { server2.get_info() });

        let info1 = handle1.await.unwrap();
        let info2 = handle2.await.unwrap();

        assert_eq!(info1.server_info.name, info2.server_info.name);
    }

    #[test]
    fn test_get_version_returns_version() {
        let server = XbergMcp::with_config(ExtractionConfig::default());

        let result = server.get_version(rmcp::handler::server::wrapper::Parameters(
            crate::mcp::params::EmptyParams {},
        ));

        assert!(result.is_ok());
        let call_result = result.unwrap();
        if let Some(content) = call_result.content.first() {
            match content {
                ContentBlock::Text(text) => {
                    let parsed: serde_json::Value = serde_json::from_str(&text.text).expect("Should be valid JSON");
                    assert_eq!(parsed["version"], env!("CARGO_PKG_VERSION"));
                }
                _ => panic!("Expected text content"),
            }
        } else {
            panic!("Expected content in result");
        }
        assert!(
            call_result.structured_content.is_some(),
            "get_version should have structured_content"
        );
        let sc = call_result.structured_content.unwrap();
        assert_eq!(sc["version"], env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn test_cache_manifest_returns_json() {
        let server = XbergMcp::with_config(ExtractionConfig::default());

        let result = server.cache_manifest(rmcp::handler::server::wrapper::Parameters(
            crate::mcp::params::EmptyParams {},
        ));

        assert!(result.is_ok());
        let call_result = result.unwrap();
        if let Some(content) = call_result.content.first() {
            match content {
                ContentBlock::Text(text) => {
                    let parsed: serde_json::Value = serde_json::from_str(&text.text).expect("Should be valid JSON");
                    assert!(parsed.get("xberg_version").is_some());
                    assert!(parsed.get("model_count").is_some());
                    assert!(parsed.get("models").is_some());
                }
                _ => panic!("Expected text content"),
            }
        } else {
            panic!("Expected content in result");
        }
        assert!(
            call_result.structured_content.is_some(),
            "cache_manifest should have structured_content"
        );
    }

    #[test]
    fn cache_manifest_tool_and_resource_list_the_model_registry() {
        let expected = serde_json::to_value(crate::models::manifest()).expect("manifest serializes");
        let server = XbergMcp::with_config(ExtractionConfig::default());

        let tool = server
            .cache_manifest(rmcp::handler::server::wrapper::Parameters(
                crate::mcp::params::EmptyParams {},
            ))
            .expect("manifest tool succeeds")
            .structured_content
            .expect("structured content");
        assert_eq!(tool["models"], expected);

        let resource = crate::mcp::resources::read_resource(crate::mcp::resources::URI_MODELS)
            .expect("models resource is readable");
        let rmcp::model::ResourceContents::TextResourceContents { text, .. } = &resource.contents[0] else {
            panic!("expected text contents");
        };
        let resource: serde_json::Value = serde_json::from_str(text).expect("resource is JSON");
        assert_eq!(resource["models"], expected);
    }

    #[tokio::test]
    async fn should_dispatch_mixed_layout_overrides_in_mcp_batch() {
        use crate::batch_layout_probe::BatchLayoutProbe;

        const MIME: &str = "text/x-r-markdown";
        let _probe = BatchLayoutProbe::register(&[MIME]);
        for base_layout in [false, true] {
            let server = XbergMcp::with_config(ExtractionConfig {
                use_layout_for_markdown: base_layout,
                use_cache: false,
                ..Default::default()
            });
            let params = crate::mcp::params::ExtractBatchParams {
                inputs: vec![
                    serde_json::json!({"kind": "bytes", "bytes": [65], "mime_type": MIME, "use_layout_for_markdown": true}),
                    serde_json::json!({"kind": "bytes", "bytes": [66], "mime_type": MIME}),
                    serde_json::json!({"kind": "bytes", "bytes": [67], "mime_type": MIME, "use_layout_for_markdown": false}),
                ],
                config: None,
                pdf_password: None,
                response_format: None,
                max_output_chars: None,
            };
            let result = server.extract_batch(Parameters(params)).await.unwrap();
            let output = serde_json::from_str(text_block(&result)).unwrap();
            BatchLayoutProbe::assert_output(&output, base_layout);
        }
    }

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    #[tokio::test]
    async fn should_hold_a_per_input_limit_to_the_server_value_when_the_request_drops_the_section() {
        let server = XbergMcp::with_config(ExtractionConfig {
            keywords: Some(crate::keywords::KeywordConfig {
                max_input_bytes: 40,
                ..Default::default()
            }),
            use_cache: false,
            ..Default::default()
        });
        let input = serde_json::json!({
            "kind": "bytes",
            "bytes": b"alpha beta gamma delta epsilon zeta eta theta iota kappa lambda omicron sigma".to_vec(),
            "mime_type": "text/plain",
            "config": {"keywords": {"max_input_bytes": 1_000_000}}
        });
        let request_config = serde_json::json!({"keywords": null});

        let single = server
            .extract(Parameters(crate::mcp::params::ExtractParams {
                input: input.clone(),
                config: Some(request_config.clone()),
                pdf_password: None,
                response_format: None,
                max_output_chars: None,
            }))
            .await
            .unwrap();
        let batch = server
            .extract_batch(Parameters(crate::mcp::params::ExtractBatchParams {
                inputs: vec![input],
                config: Some(request_config),
                pdf_password: None,
                response_format: None,
                max_output_chars: None,
            }))
            .await
            .unwrap();

        for result in [single, batch] {
            let output: serde_json::Value = serde_json::from_str(text_block(&result)).unwrap();
            let warning = output["results"][0]["processing_warnings"]
                .as_array()
                .and_then(|warnings| {
                    warnings
                        .iter()
                        .find(|warning| warning["source"] == "keyword_extraction")
                })
                .and_then(|warning| warning["message"].as_str());
            assert_eq!(
                warning
                    .and_then(|message| message.split_once(';'))
                    .map(|(limit, _)| limit),
                Some("Document exceeds keywords.max_input_bytes (40 bytes)"),
                "{output}"
            );
        }
    }

    #[test]
    fn batch_input_preserves_the_pdf_page_limit() {
        let config = ExtractionConfig::default();
        let input = serde_json::json!({"kind": "uri", "uri": "preview.pdf", "pdf_page_limit": 2});
        assert_eq!(parse_extract_input(input, &config).unwrap().pdf_page_limit, Some(2));
        let invalid = serde_json::json!({"kind": "uri", "uri": "preview.pdf", "pdf_page_limit": 1.5});
        assert!(parse_extract_input(invalid, &config).is_err());
    }

    #[test]
    fn should_reject_unknown_key_but_accept_batch_item_options_in_mcp_batch() {
        let config = ExtractionConfig::default();
        let input = serde_json::json!({
            "kind": "uri",
            "uri": "preview.pdf",
            "pdf_page_limit": 1,
            "use_layout_for_markdown": true
        });
        let options = parse_extract_input(input, &config).expect("batch item options parse");
        assert_eq!(options.pdf_page_limit, Some(1));
        assert_eq!(options.use_layout_for_markdown, Some(true));

        let unknown = serde_json::json!({"kind": "uri", "uri": "preview.pdf", "pdf_page_limits": 1});
        let error = parse_extract_input(unknown, &config).expect_err("an unknown key must be rejected");
        assert!(
            error.message.contains("unknown field `pdf_page_limits`"),
            "{}",
            error.message
        );
    }

    #[tokio::test]
    async fn should_reject_non_boolean_layout_option_in_mcp_batch() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let params = crate::mcp::params::ExtractBatchParams {
            inputs: vec![
                serde_json::json!({"kind": "uri", "uri": "first.pdf", "use_layout_for_markdown": "false"}),
                serde_json::json!({"kind": "uri", "uri": "second.pdf"}),
            ],
            config: None,
            pdf_password: None,
            response_format: None,
            max_output_chars: None,
        };
        let error = server
            .extract_batch(rmcp::handler::server::wrapper::Parameters(params))
            .await
            .unwrap_err();

        assert_eq!(
            error.message,
            "Invalid ExtractInput: invalid type: string \"false\", expected a boolean"
        );
    }

    fn http_server_without_local_paths() -> XbergMcp {
        XbergMcp::with_config(ExtractionConfig::default()).for_http(false, false)
    }

    #[tokio::test]
    async fn should_reject_local_path_and_file_uri_on_http_transport_without_opt_in() {
        let server = http_server_without_local_paths();

        for uri in ["/etc/passwd", "file:///etc/passwd", "relative/report.pdf"] {
            let params = crate::mcp::params::ExtractParams {
                input: serde_json::json!({"kind": "uri", "uri": uri}),
                config: None,
                pdf_password: None,
                response_format: None,
                max_output_chars: None,
            };
            let error = server.extract(Parameters(params)).await.unwrap_err();
            assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS, "{uri}");
            assert_eq!(error.message, LOCAL_URI_INPUTS_DISABLED, "{uri}");

            let params = crate::mcp::params::ExtractBatchParams {
                inputs: vec![
                    serde_json::json!({"kind": "bytes", "bytes": [65], "mime_type": "text/plain"}),
                    serde_json::json!({"kind": "uri", "uri": uri}),
                ],
                config: None,
                pdf_password: None,
                response_format: None,
                max_output_chars: None,
            };
            let error = server.extract_batch(Parameters(params)).await.unwrap_err();
            assert_eq!(error.message, LOCAL_URI_INPUTS_DISABLED, "{uri}");
        }
    }

    #[test]
    fn should_redact_server_paths_from_tool_errors_only_on_http_transport() {
        let error = || crate::XbergError::parsing("cannot open /srv/xberg/models/layout.onnx: truncated");

        let http = http_server_without_local_paths().xberg_error(error());
        assert_eq!(
            http.code,
            rmcp::model::ErrorCode(crate::mcp::errors::MCP_DOCUMENT_PARSE_ERROR)
        );
        assert_eq!(http.message, "Parsing error: cannot open <path>: truncated");

        let stdio = XbergMcp::with_config(ExtractionConfig::default()).xberg_error(error());
        assert_eq!(
            stdio.message,
            "Parsing error: cannot open /srv/xberg/models/layout.onnx: truncated"
        );
    }

    #[test]
    fn should_redact_per_input_batch_errors_only_on_http_transport() {
        let result = || crate::ExtractionResult {
            errors: vec![crate::ExtractionErrorItem {
                index: 1,
                code: 2,
                error_type: "parsing".to_string(),
                source: "report.pdf".to_string(),
                message: "Parsing error: cannot open /srv/xberg/tmp/upload-7.pdf: truncated".to_string(),
            }],
            ..Default::default()
        };

        let mut http = result();
        http_server_without_local_paths().redact_result_errors(&mut http);
        assert_eq!(http.errors[0].message, "Parsing error: cannot open <path>: truncated");
        assert_eq!(http.errors[0].source, "report.pdf");

        let mut stdio = result();
        XbergMcp::with_config(ExtractionConfig::default()).redact_result_errors(&mut stdio);
        assert_eq!(
            stdio.errors[0].message,
            "Parsing error: cannot open /srv/xberg/tmp/upload-7.pdf: truncated"
        );
    }

    #[test]
    fn should_give_filesystem_tool_errors_a_fixed_message_only_on_http_transport() {
        let error = || {
            crate::XbergError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "File does not exist: \"/srv/my docs/a.pdf\"",
            ))
        };

        let http = http_server_without_local_paths().xberg_error(error());
        assert_eq!(http.code, rmcp::model::ErrorCode::INTERNAL_ERROR);
        assert_eq!(http.message, "IO error: file not found");
        for fragment in ["srv", "my docs", "a.pdf"] {
            assert!(!http.message.contains(fragment), "{fragment} survived");
        }

        let stdio = XbergMcp::with_config(ExtractionConfig::default()).xberg_error(error());
        assert!(stdio.message.contains("/srv/my docs/a.pdf"), "{}", stdio.message);
    }

    #[test]
    fn should_give_filesystem_download_errors_a_fixed_message_only_on_http_transport() {
        let error = || {
            crate::XbergError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "cannot write 'C:\\Program Files\\x\\a.pdf'",
            ))
        };
        let context = || "Failed to download NER model 'gliner'".to_string();

        let http = http_server_without_local_paths().download_error(context(), error());
        assert_eq!(http.code, rmcp::model::ErrorCode::INTERNAL_ERROR);
        assert_eq!(
            http.message,
            "Failed to download NER model 'gliner': IO error: permission denied"
        );
        for fragment in ["Program", "Files", "a.pdf"] {
            assert!(!http.message.contains(fragment), "{fragment} survived");
        }

        let stdio = XbergMcp::with_config(ExtractionConfig::default()).download_error(context(), error());
        assert!(stdio.message.contains("Program Files"), "{}", stdio.message);
    }

    #[test]
    fn should_hide_untyped_download_error_details_only_on_http_transport() {
        let context = "Failed to download formula recognition models";
        let detail = "cannot create model cache dir \"/srv/my docs/formula\": denied";

        let http = http_server_without_local_paths().opaque_download_error(context, &detail);
        assert_eq!(http.code, rmcp::model::ErrorCode::INTERNAL_ERROR);
        assert_eq!(http.message, context);

        let stdio = XbergMcp::with_config(ExtractionConfig::default()).opaque_download_error(context, &detail);
        assert_eq!(stdio.message, format!("{context}: {detail}"));
    }

    #[test]
    fn should_label_warmed_ner_model_without_its_cache_path() {
        assert_eq!(
            ner_warm_label("gliner-small"),
            "ner gliner (gliner-small) (Hugging Face cache)"
        );
    }

    #[test]
    fn should_hide_cache_directory_from_cache_stats_only_on_http_transport() {
        let cache_dir = crate::cache_dir::resolve_cache_base().to_string_lossy().into_owned();

        let http = http_server_without_local_paths()
            .cache_stats(Parameters(crate::mcp::params::EmptyParams {}))
            .expect("cache stats are readable");
        let structured = http.structured_content.expect("structured output");
        assert_eq!(structured["directory"], "<path>");
        let text = serde_json::to_string(&http.content).expect("content serializes");
        assert!(text.contains("Directory: <path>"), "{text}");
        assert!(!text.contains(&cache_dir), "{text}");

        let stdio = XbergMcp::with_config(ExtractionConfig::default())
            .cache_stats(Parameters(crate::mcp::params::EmptyParams {}))
            .expect("cache stats are readable");
        assert_eq!(
            stdio.structured_content.expect("structured output")["directory"],
            serde_json::json!(cache_dir)
        );
    }

    #[test]
    fn should_reject_detect_mime_type_on_http_transport_without_opt_in() {
        let params = crate::mcp::params::DetectMimeTypeParams {
            path: "/etc/passwd".to_string(),
            use_content: true,
        };

        let error = http_server_without_local_paths()
            .detect_mime_type(Parameters(params))
            .unwrap_err();

        assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        assert_eq!(error.message, LOCAL_URI_INPUTS_DISABLED);
    }

    #[test]
    fn should_accept_remote_inputs_on_http_transport_and_local_paths_on_stdio() {
        let remote = crate::ExtractInput {
            uri: Some("https://example.com/report.pdf".to_string()),
            ..Default::default()
        };
        let local = crate::ExtractInput {
            uri: Some("/srv/report.pdf".to_string()),
            ..Default::default()
        };

        assert!(http_server_without_local_paths().reject_local_input(&remote).is_ok());
        assert!(
            http_server_without_local_paths()
                .reject_local_input(&crate::ExtractInput::from_bytes(b"x".to_vec(), "text/plain", None))
                .is_ok()
        );
        let stdio = XbergMcp::with_config(ExtractionConfig::default());
        assert!(stdio.reject_local_input(&local).is_ok());
        assert!(
            XbergMcp::with_config(ExtractionConfig::default())
                .for_http(true, false)
                .reject_local_input(&local)
                .is_ok()
        );
    }

    #[test]
    fn should_disable_local_url_flags_for_request_and_per_input_overrides_without_opt_in() {
        let mut config = ExtractionConfig::default();
        http_server_without_local_paths().apply_local_path_policy(&mut config);
        assert!(!config.url.allow_local_file_inputs);
        assert!(!config.url.allow_file_uris);

        let value = serde_json::json!({
            "kind": "uri",
            "uri": "https://example.com/report.pdf",
            "config": {"url": {"allow_local_file_inputs": true, "allow_file_uris": true}}
        });
        let input = parse_extract_input(value, &config).expect("remote input parses");
        let url = input
            .config
            .and_then(|config| config.url)
            .expect("per-input url config");
        assert!(!url.allow_local_file_inputs);
        assert!(!url.allow_file_uris);

        let mut stdio_config = ExtractionConfig::default();
        XbergMcp::with_config(ExtractionConfig::default()).apply_local_path_policy(&mut stdio_config);
        assert!(stdio_config.url.allow_local_file_inputs);
        assert!(stdio_config.url.allow_file_uris);
    }

    #[tokio::test]
    async fn extract_batch_rejects_more_inputs_than_the_configured_cap() {
        let mut server = XbergMcp::with_config(ExtractionConfig::default());
        server.max_inputs = Some(1);
        let params = crate::mcp::params::ExtractBatchParams {
            inputs: vec![
                serde_json::json!({"kind": "bytes", "bytes": [65], "mime_type": "text/plain"}),
                serde_json::json!({"kind": "bytes", "bytes": [66], "mime_type": "text/plain"}),
            ],
            config: None,
            pdf_password: None,
            response_format: None,
            max_output_chars: None,
        };

        let error = server
            .extract_batch(rmcp::handler::server::wrapper::Parameters(params))
            .await
            .unwrap_err();
        assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        assert_eq!(error.message, "Too many inputs: 2 exceeds the limit of 1 per request");
    }

    #[tokio::test]
    async fn extract_batch_allows_inputs_at_or_below_the_cap() {
        let mut server = XbergMcp::with_config(ExtractionConfig {
            use_cache: false,
            ..Default::default()
        });
        server.max_inputs = Some(1);
        let params = crate::mcp::params::ExtractBatchParams {
            inputs: vec![serde_json::json!({"kind": "bytes", "bytes": [65], "mime_type": "text/plain"})],
            config: None,
            pdf_password: None,
            response_format: None,
            max_output_chars: None,
        };

        let result = server
            .extract_batch(rmcp::handler::server::wrapper::Parameters(params))
            .await
            .expect("one input fits the cap");
        assert_eq!(result.structured_content.expect("structure")["summary"]["inputs"], 1);
    }

    #[tokio::test]
    async fn test_extract_batch_empty_inputs_returns_empty_envelope() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let params = crate::mcp::params::ExtractBatchParams {
            inputs: vec![],
            config: None,
            pdf_password: None,
            response_format: None,
            max_output_chars: None,
        };

        let result = server
            .extract_batch(rmcp::handler::server::wrapper::Parameters(params))
            .await;
        assert!(result.is_ok());
        let result = result.unwrap();
        let structured = result.structured_content.expect("structured content should exist");
        assert_eq!(structured["summary"]["inputs"], 0);
        assert_eq!(structured["summary"]["results"], 0);
        assert_eq!(structured["summary"]["errors"], 0);
    }

    #[test]
    fn test_wire_text_is_compact_and_equals_the_serialized_result() {
        let output = crate::ExtractionResult::default();
        let text = format_extraction_result_for_wire(&output, false);
        assert!(!text.contains('\n'), "wire text must be compact JSON, got: {text}");
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, serde_json::to_value(&output).unwrap());
    }

    #[test]
    fn test_capabilities_declare_resources_prompts_completions() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let info = server.get_info();
        assert!(
            info.capabilities.resources.is_some(),
            "resources capability should be declared"
        );
        assert!(
            info.capabilities.prompts.is_some(),
            "prompts capability should be declared"
        );
        assert!(
            info.capabilities.completions.is_some(),
            "completions capability should be declared"
        );
        assert!(info.capabilities.tools.is_some(), "tools capability should be declared");
    }

    #[tokio::test]
    async fn test_output_schema_present_on_structured_tools() {
        let router = XbergMcp::tool_router();
        let tools = router.list_all();
        let structured_tools = [
            "extract",
            "extract_batch",
            "detect_mime_type",
            "get_version",
            "list_formats",
            "cache_stats",
            "cache_manifest",
            "cache_clear",
            "cache_warm",
        ];
        for name in structured_tools {
            let tool = tools
                .iter()
                .find(|t| t.name == name)
                .unwrap_or_else(|| panic!("tool '{}' not found", name));
            assert!(
                tool.output_schema.is_some(),
                "tool '{}' should have output_schema",
                name
            );
        }
    }

    /// Every registered MCP tool must declare a typed output schema (#250).
    ///
    /// The test above pins a hardcoded list, so a tool added later without an
    /// `output_schema` would pass it unnoticed. This one is exhaustive over
    /// whatever the router actually exposes, and pins the exact tool set so a
    /// silent addition or removal has to be acknowledged here.
    #[tokio::test]
    async fn should_declare_output_schema_on_every_registered_tool() {
        let router = XbergMcp::tool_router();
        let tools = router.list_all();

        let mut names: Vec<String> = tools.iter().map(|tool| tool.name.to_string()).collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "cache_clear",
                "cache_manifest",
                "cache_stats",
                "cache_warm",
                "detect_mime_type",
                "extract",
                "extract_batch",
                "get_version",
                "list_formats",
            ],
            "unexpected MCP tool set"
        );

        let missing: Vec<String> = tools
            .iter()
            .filter(|tool| tool.output_schema.is_none())
            .map(|tool| tool.name.to_string())
            .collect();
        assert_eq!(
            missing,
            Vec::<String>::new(),
            "every MCP tool must declare output_schema so clients can parse structured_content"
        );
    }

    #[test]
    fn test_record_warmed_model_reports_only_confirmed_cache_dispositions() {
        let mut available = Vec::new();
        let mut downloaded = Vec::new();
        let mut already_cached = Vec::new();

        record_warmed_model(
            &mut available,
            &mut downloaded,
            &mut already_cached,
            "availability-only".to_string(),
            CacheWarmDisposition::AvailabilityConfirmed,
        );
        record_warmed_model(
            &mut available,
            &mut downloaded,
            &mut already_cached,
            "downloaded".to_string(),
            CacheWarmDisposition::Downloaded,
        );
        record_warmed_model(
            &mut available,
            &mut downloaded,
            &mut already_cached,
            "cached".to_string(),
            CacheWarmDisposition::AlreadyCached,
        );

        assert_eq!(
            available,
            vec!["availability-only", "downloaded", "cached"],
            "every successful warm operation must be reported as available"
        );
        assert_eq!(
            downloaded,
            vec!["downloaded"],
            "only a confirmed download belongs in downloaded"
        );
        assert_eq!(
            already_cached,
            vec!["cached"],
            "only a confirmed cache hit belongs in already_cached"
        );
    }

    #[test]
    fn test_list_resources_returns_expected_uris() {
        let result = crate::mcp::resources::list_resources();
        let uris: Vec<&str> = result.resources.iter().map(|r| r.uri.as_str()).collect();
        assert!(uris.contains(&"xberg://formats"), "formats resource missing");
        assert!(uris.contains(&"xberg://models"), "models resource missing");
        assert!(
            uris.contains(&"xberg://languages/ocr"),
            "ocr languages resource missing"
        );
    }

    #[test]
    fn test_read_resource_formats_roundtrip() {
        let result =
            crate::mcp::resources::read_resource("xberg://formats").expect("formats resource should be readable");
        assert!(!result.contents.is_empty());
        if let ResourceContents::TextResourceContents { text, .. } = &result.contents[0] {
            let _: serde_json::Value = serde_json::from_str(text).expect("formats should be valid JSON");
        } else {
            panic!("Expected TextResourceContents");
        }
    }

    #[test]
    fn test_list_prompts_returns_workflows() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let prompts = server.prompt_router.list_all();
        let names: Vec<&str> = prompts.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"extract_document"), "extract_document prompt missing");
        assert!(names.contains(&"extract_with_ocr"), "extract_with_ocr prompt missing");
        assert!(names.contains(&"semantic_search"), "semantic_search prompt missing");
    }

    #[test]
    fn test_complete_ocr_language_by_prefix() {
        let candidates = complete_ocr_languages("en");
        assert!(!candidates.is_empty(), "should return candidates for prefix 'en'");
        assert!(
            candidates.iter().any(|c| c == "eng"),
            "eng should be in completions for prefix 'en'"
        );
    }

    #[cfg(feature = "embedding-presets")]
    #[test]
    fn test_complete_embedding_presets() {
        let candidates = complete_embedding_presets("b");
        assert_eq!(candidates, vec!["balanced"]);
    }

    #[cfg(feature = "embedding-presets")]
    #[test]
    fn every_completed_embedding_preset_exists() {
        let candidates = complete_embedding_presets("");

        assert_eq!(candidates, crate::embeddings::list_presets());
        assert!(!candidates.is_empty());
        for name in candidates {
            assert!(crate::embeddings::get_preset(&name).is_some(), "{name}");
        }
    }

    #[test]
    fn test_complete_chunker_types_empty_prefix_returns_all() {
        let candidates = complete_chunker_types("");
        assert_eq!(candidates, ["text", "markdown", "yaml", "semantic"]);
    }

    #[test]
    fn test_complete_output_formats() {
        let candidates = complete_output_formats("j");
        assert_eq!(candidates, vec!["json"]);
    }

    #[cfg(feature = "mcp-http")]
    #[test]
    fn test_build_streamable_http_config_empty_preserves_rmcp_default() {
        let config = build_streamable_http_config(&[], 1024);
        assert_eq!(config.max_request_body_bytes, 1024);
        let default_config = StreamableHttpServerConfig::default();
        assert_eq!(
            config.allowed_hosts, default_config.allowed_hosts,
            "empty extra hosts must leave rmcp's default untouched"
        );
    }

    #[cfg(feature = "mcp-http")]
    #[test]
    fn test_build_streamable_http_config_extends_default_without_replacing_it() {
        let default_hosts = StreamableHttpServerConfig::default().allowed_hosts;
        let config = build_streamable_http_config(&["proxy.example.com".to_string()], 1024);

        for host in &default_hosts {
            assert!(
                config.allowed_hosts.contains(host),
                "loopback host '{host}' must still be present after extending"
            );
        }
        assert!(
            config.allowed_hosts.contains(&"proxy.example.com".to_string()),
            "supplied host must be added"
        );
    }

    #[cfg(feature = "mcp-http")]
    #[test]
    fn test_build_streamable_http_config_trims_and_deduplicates_hosts() {
        let config = build_streamable_http_config(&[" proxy.example.com ".to_string(), "localhost".to_string()], 1024);

        let occurrences = config.allowed_hosts.iter().filter(|h| *h == "localhost").count();
        assert_eq!(
            occurrences, 1,
            "duplicate of an existing default host must not be added again"
        );
        assert!(config.allowed_hosts.contains(&"proxy.example.com".to_string()));
    }

    #[test]
    fn test_capabilities_declare_tasks_extension() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let info = server.get_info();
        assert!(
            info.capabilities.supports_tasks(),
            "SEP-2663 tasks extension capability should be declared"
        );
    }

    #[test]
    fn test_spawn_task_for_tool_rejects_non_task_eligible_name() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let request = CallToolRequestParams::new("get_version");
        let result = server.spawn_task_for_tool(request);
        assert!(
            result.is_err(),
            "non-task-eligible tool names must not materialize a task"
        );
    }

    #[test]
    fn test_spawn_task_for_tool_extract_rejects_invalid_params_synchronously() {
        let server = XbergMcp::with_config(ExtractionConfig::default());
        // No arguments at all: ExtractParams.input is required, so this must
        // fail during deserialization before any task is spawned.
        let request = CallToolRequestParams::new("extract");
        let result = server.spawn_task_for_tool(request);
        assert!(
            result.is_err(),
            "missing required 'input' field should be rejected before spawning a task"
        );
    }

    /// A root holding `inside.txt`, a sibling `secret.txt` outside it, and both paths' parent.
    struct RootedTree {
        _dir: tempfile::TempDir,
        base: std::path::PathBuf,
        root: std::path::PathBuf,
    }

    impl RootedTree {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let base = std::fs::canonicalize(dir.path()).expect("canonical tempdir");
            let root = base.join("root");
            std::fs::create_dir(&root).expect("root");
            std::fs::write(root.join("inside.txt"), "inside the root").expect("write");
            std::fs::write(base.join("secret.txt"), "outside the root").expect("write");
            Self { _dir: dir, base, root }
        }

        /// The stdio server and the HTTP server with local inputs enabled.
        fn servers(&self) -> [XbergMcp; 2] {
            let config = ExtractionConfig {
                use_cache: false,
                ..Default::default()
            };
            let server = XbergMcp::build(config, Roots::new([self.root.clone()]));
            [server.clone(), server.for_http(true, false)]
        }
    }

    fn path_text(path: &std::path::Path) -> String {
        path.to_str().expect("UTF-8 path").to_string()
    }

    fn file_uri(path: &std::path::Path) -> String {
        url::Url::from_file_path(path).expect("absolute path").into()
    }

    fn extract_params(uri: &str) -> crate::mcp::params::ExtractParams {
        serde_json::from_value(serde_json::json!({"input": {"kind": "uri", "uri": uri}})).expect("valid params")
    }

    fn detect_params(path: String) -> crate::mcp::params::DetectMimeTypeParams {
        crate::mcp::params::DetectMimeTypeParams {
            path,
            use_content: true,
        }
    }

    async fn assert_outside_roots(server: &XbergMcp, uri: &str) {
        let error = server.extract(Parameters(extract_params(uri))).await.unwrap_err();
        assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS, "{uri}");
        assert_eq!(error.message, OUTSIDE_ROOTS, "{uri}");

        let batch = serde_json::from_value(serde_json::json!({"inputs": [
            {"kind": "bytes", "bytes": [65], "mime_type": "text/plain"},
            {"kind": "uri", "uri": uri},
        ]}))
        .expect("valid params");
        let error = server.extract_batch(Parameters(batch)).await.unwrap_err();
        assert_eq!(error.message, OUTSIDE_ROOTS, "{uri}");
    }

    #[tokio::test]
    async fn should_extract_a_path_and_a_file_uri_inside_a_root() {
        let tree = RootedTree::new();
        let inside = tree.root.join("inside.txt");
        for server in tree.servers() {
            for uri in [path_text(&inside), file_uri(&inside)] {
                let result = server.extract(Parameters(extract_params(&uri))).await.expect("inside");
                assert_eq!(result.structured_content.expect("structure")["summary"]["results"], 1);
            }
            let detected = server
                .detect_mime_type(Parameters(detect_params(path_text(&inside))))
                .expect("inside");
            assert_eq!(
                detected.structured_content.expect("structure")["mime_type"],
                "text/plain"
            );
        }
    }

    #[tokio::test]
    async fn should_reject_local_inputs_that_resolve_outside_the_roots() {
        let tree = RootedTree::new();
        let secret = tree.base.join("secret.txt");
        for server in tree.servers() {
            for uri in [
                path_text(&tree.root.join("..").join("secret.txt")),
                path_text(&secret),
                file_uri(&secret),
                path_text(&tree.root.join("missing.txt")),
            ] {
                assert_outside_roots(&server, &uri).await;
            }
            let error = server
                .detect_mime_type(Parameters(detect_params(path_text(&secret))))
                .unwrap_err();
            assert_eq!(error.message, OUTSIDE_ROOTS);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_resolve_a_symlink_before_comparing_it_with_the_roots() {
        let tree = RootedTree::new();
        let link = tree.root.join("link.txt");
        std::os::unix::fs::symlink(tree.base.join("secret.txt"), &link).expect("symlink");
        for server in tree.servers() {
            assert_outside_roots(&server, &path_text(&link)).await;
            assert_outside_roots(&server, &file_uri(&link)).await;
        }
    }

    fn text_block(result: &CallToolResult) -> &str {
        match result.content.as_slice() {
            [ContentBlock::Text(text)] => &text.text,
            other => panic!("expected one text block, got {other:?}"),
        }
    }

    const MARKER: &str = "zqxmarker";

    async fn extract_text(document: &str, max_output_chars: Option<usize>) -> CallToolResult {
        let server = XbergMcp::with_config(ExtractionConfig {
            use_cache: false,
            ..Default::default()
        });
        let params = serde_json::from_value(serde_json::json!({
            "input": {"kind": "bytes", "bytes": document.as_bytes(), "mime_type": "text/plain"},
            "max_output_chars": max_output_chars,
        }))
        .expect("valid params");
        server.extract(Parameters(params)).await.expect("extraction succeeds")
    }

    #[tokio::test]
    async fn should_cut_the_text_block_at_max_output_chars() {
        let document = format!("{MARKER} {}", "word ".repeat(1000));
        let result = extract_text(&document, Some(100)).await;

        assert_eq!(text_block(&result).chars().count(), 100);
        let structured = result.structured_content.expect("structure");
        assert_eq!(structured["truncated"], true);
        let total_chars = structured["total_chars"].as_u64().expect("a length");
        assert!(total_chars > document.len() as u64, "{total_chars}");
        assert_eq!(structured.to_string().matches(MARKER).count(), 0);
        assert_eq!(structured["results"][0]["mime_type"], "text/plain");
    }

    #[tokio::test]
    async fn should_send_the_document_content_once() {
        let result = extract_text(&format!("{MARKER} short"), None).await;

        let text = text_block(&result);
        assert_eq!(text.matches(MARKER).count(), 1);
        let structured = result.structured_content.clone().expect("structure");
        assert_eq!(structured.to_string().matches(MARKER).count(), 0);
        assert_eq!(structured["truncated"], false);
        assert_eq!(structured["total_chars"], text.chars().count());
    }

    #[cfg(feature = "tree-sitter")]
    #[tokio::test]
    async fn should_send_source_code_chunks_only_in_the_text_block() {
        let server = XbergMcp::with_config(ExtractionConfig {
            use_cache: false,
            ..Default::default()
        });
        let source = format!("#!/usr/bin/env python3\ndef greet():\n    return \"{MARKER}\"\n");
        let params = serde_json::from_value(serde_json::json!({
            "input": {"kind": "bytes", "bytes": source.as_bytes(), "mime_type": "text/x-source-code"},
            "config": {"tree_sitter": {"process": {"chunk_max_size": 1000}}},
        }))
        .expect("valid params");
        let result = server.extract(Parameters(params)).await.expect("extraction succeeds");

        let text: serde_json::Value = serde_json::from_str(text_block(&result)).expect("JSON text block");
        let chunk = &text["results"][0]["metadata"]["format"]["chunks"][0]["text"];
        assert!(chunk.as_str().expect("chunk text").contains(MARKER), "{chunk}");

        let structured = result.structured_content.expect("structure");
        assert_eq!(structured["results"][0]["metadata"]["format"]["format_type"], "code");
        assert_eq!(structured.to_string().matches(MARKER).count(), 0);
    }

    #[test]
    fn should_leave_the_source_code_data_tree_out_of_structured_content() {
        use crate::types::metadata::{CodeDataNode, CodeDataNodeKind, CodeMetadata, FormatMetadata};

        let output = crate::ExtractionResult::single(crate::types::ExtractedDocument {
            metadata: crate::types::Metadata {
                format: Some(FormatMetadata::Code(CodeMetadata {
                    chunks: Vec::new(),
                    data: Some(CodeDataNode {
                        kind: CodeDataNodeKind::KeyValue,
                        key: Some("name".to_string()),
                        value: Some(MARKER.to_string()),
                        attributes: Vec::new(),
                        children: Vec::new(),
                        byte_start: 0,
                        byte_end: 1,
                    }),
                })),
                ..Default::default()
            },
            ..Default::default()
        });
        let result = tool_output(&output, false, DEFAULT_MAX_OUTPUT_CHARS);

        assert_eq!(text_block(&result).matches(MARKER).count(), 1);
        let structured = result.structured_content.expect("structure");
        assert_eq!(structured["results"][0]["metadata"]["format"]["format_type"], "code");
        assert_eq!(structured.to_string().matches(MARKER).count(), 0);
    }

    #[test]
    fn should_cut_multi_byte_text_between_characters() {
        let output = crate::ExtractionResult::single(crate::types::ExtractedDocument {
            content: "é€𝄞".repeat(100),
            ..Default::default()
        });
        let full = format_extraction_result_for_wire(&output, false);
        let first_multi_byte = full.chars().position(|c| !c.is_ascii()).expect("multi-byte content");

        for max_chars in first_multi_byte..first_multi_byte + 4 {
            let result = tool_output(&output, false, max_chars);
            assert_eq!(text_block(&result), full.chars().take(max_chars).collect::<String>());
            let structured = result.structured_content.expect("structure");
            assert_eq!(structured["truncated"], true);
            assert_eq!(structured["total_chars"], full.chars().count());
        }
    }

    #[test]
    fn should_default_and_cap_max_output_chars_and_reject_zero() {
        assert_eq!(output_char_limit(None).unwrap(), 100_000);
        assert_eq!(output_char_limit(Some(7)).unwrap(), 7);
        assert_eq!(output_char_limit(Some(usize::MAX)).unwrap(), 1_000_000);
        let error = output_char_limit(Some(0)).unwrap_err();
        assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        assert_eq!(error.message, "max_output_chars must be greater than zero");
    }

    #[tokio::test]
    async fn should_extract_a_base64_bytes_input() {
        let server = XbergMcp::with_config(ExtractionConfig {
            use_cache: false,
            output_format: crate::core::config::OutputFormat::Plain,
            ..Default::default()
        });
        let params = serde_json::from_value(serde_json::json!({
            "input": {"kind": "bytes", "bytes": "aGVsbG8gYmFzZTY0", "mime_type": "text/plain"}
        }))
        .expect("valid params");

        let result = server.extract(Parameters(params)).await.expect("extraction succeeds");

        let output: serde_json::Value = serde_json::from_str(text_block(&result)).expect("JSON");
        assert_eq!(output["results"][0]["content"], "hello base64");
    }

    #[test]
    fn should_leave_remote_and_byte_inputs_as_they_are() {
        let tree = RootedTree::new();
        for server in tree.servers() {
            for uri in [
                "https://example.com/report.pdf",
                "http://example.com/",
                "s3://bucket/key",
            ] {
                let mut input = crate::ExtractInput {
                    kind: crate::ExtractInputKind::Uri,
                    uri: Some(uri.to_string()),
                    ..Default::default()
                };
                server.confine_to_roots(&mut input).expect("not a local input");
                assert_eq!(input.uri.as_deref(), Some(uri));
            }
            let mut bytes = crate::ExtractInput::from_bytes(b"x".to_vec(), "text/plain", None);
            server.confine_to_roots(&mut bytes).expect("not a local input");
        }
    }

    /// Drives `server` as a JSON-RPC client that declares `declared` as its only root, and
    /// returns the response to a `detect_mime_type` call for `path`.
    async fn detect_as_client_with_root(
        server: XbergMcp,
        declared: &std::path::Path,
        path: &std::path::Path,
    ) -> serde_json::Value {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let (server_io, client_io) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(async move {
            let service = server.serve(tokio::io::split(server_io)).await.expect("initialize");
            let _ = service.waiting().await;
        });
        let (read, mut write) = tokio::io::split(client_io);
        let mut lines = BufReader::new(read).lines();

        let opening = [
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {"roots": {}},
                "clientInfo": {"name": "test", "version": "1"},
            }}),
            serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                "name": "detect_mime_type",
                "arguments": {"path": path_text(path)},
            }}),
        ];
        for message in opening {
            write.write_all(format!("{message}\n").as_bytes()).await.expect("send");
        }

        let response = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let line = lines.next_line().await.expect("read").expect("an open stream");
                let message: serde_json::Value = serde_json::from_str(&line).expect("JSON-RPC");
                if message["method"] == "roots/list" {
                    let reply = serde_json::json!({"jsonrpc": "2.0", "id": message["id"], "result": {
                        "roots": [{"uri": file_uri(declared)}],
                    }});
                    write.write_all(format!("{reply}\n").as_bytes()).await.expect("send");
                } else if message["id"] == 2 {
                    return message;
                }
            }
        })
        .await
        .expect("the server answers the call");
        serving.abort();
        response
    }

    #[tokio::test]
    async fn should_use_the_roots_a_stdio_client_declares_instead_of_the_configured_ones() {
        let tree = RootedTree::new();
        let [configured, _] = tree.servers();

        let declared = detect_as_client_with_root(configured.clone(), &tree.base, &tree.base.join("secret.txt")).await;
        assert_eq!(declared["result"]["structuredContent"]["mime_type"], "text/plain");

        let narrowed = tree.base.join("other");
        std::fs::create_dir(&narrowed).expect("dir");
        let rejected = detect_as_client_with_root(configured, &narrowed, &tree.root.join("inside.txt")).await;
        assert_eq!(rejected["error"]["message"], OUTSIDE_ROOTS);
    }

    #[tokio::test]
    async fn should_keep_the_configured_roots_when_an_http_client_declares_its_own() {
        let tree = RootedTree::new();
        let [_, http] = tree.servers();

        let response = detect_as_client_with_root(http, &tree.base, &tree.base.join("secret.txt")).await;

        assert_eq!(response["error"]["message"], OUTSIDE_ROOTS);
    }

    #[tokio::test]
    async fn test_spawn_task_for_tool_extract_task_reaches_terminal_state() {
        let tree = RootedTree::new();
        let [server, _] = tree.servers();
        let mut arguments = rmcp::model::JsonObject::new();
        arguments.insert(
            "input".to_string(),
            serde_json::json!({"kind": "uri", "uri": path_text(&tree.root.join("missing.bin"))}),
        );
        let request = CallToolRequestParams::new("extract").with_arguments(arguments);

        let response = server
            .spawn_task_for_tool(request)
            .expect("valid extract params should materialize a task");
        let task_id = match response {
            CallToolResponse::Task(create) => create.task.task_id,
            other => panic!("expected CreateTaskResult, got {other:?}"),
        };

        let mut detailed = server
            .tasks
            .get_task(&task_id)
            .expect("task should exist right after spawn");
        for _ in 0..200 {
            if detailed.status().is_terminal() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            detailed = server
                .tasks
                .get_task(&task_id)
                .expect("task should still be tracked while polling");
        }

        assert_eq!(
            detailed.status(),
            TaskStatus::Failed,
            "extraction from a nonexistent path should settle as a failed task, not hang"
        );
    }

    fn probe_input(probe: &crate::cancellation::probe::Probe) -> serde_json::Value {
        serde_json::json!({"kind": "bytes", "bytes": probe.content().as_bytes(), "mime_type": "text/plain"})
    }

    const PROBE_CHILD_ROOT: &str = "XBERG_MCP_PROBE_CHILD";

    fn run_probe_child(child: &str) {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        let qualified = format!("{module}::{child}");
        crate::utils::test_support::run_child_test(&qualified, PROBE_CHILD_ROOT, child, |_| {});
    }

    fn in_probe_child() -> bool {
        crate::utils::test_support::child_test_root(PROBE_CHILD_ROOT).is_some()
    }

    #[test]
    fn dropping_an_mcp_extract_call_cancels_its_extraction() {
        run_probe_child("dropping_an_mcp_extract_call_cancels_its_extraction_child");
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess by dropping_an_mcp_extract_call_cancels_its_extraction"]
    async fn dropping_an_mcp_extract_call_cancels_its_extraction_child() {
        if !in_probe_child() {
            return;
        }
        let mut probe = crate::cancellation::probe::Probe::register("mcp-extract");
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let params = serde_json::from_value(serde_json::json!({"input": probe_input(&probe)})).expect("valid params");
        let call = tokio::spawn(async move { server.extract(Parameters(params)).await });
        let token = probe.token().await;
        assert!(!token.is_cancelled());

        call.abort();

        crate::cancellation::probe::assert_cancelled(&token).await;
    }

    #[test]
    fn dropping_an_mcp_batch_call_cancels_its_extraction() {
        run_probe_child("dropping_an_mcp_batch_call_cancels_its_extraction_child");
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess by dropping_an_mcp_batch_call_cancels_its_extraction"]
    async fn dropping_an_mcp_batch_call_cancels_its_extraction_child() {
        if !in_probe_child() {
            return;
        }
        let mut probe = crate::cancellation::probe::Probe::register("mcp-batch");
        let server = XbergMcp::with_config(ExtractionConfig::default());
        let params =
            serde_json::from_value(serde_json::json!({"inputs": [probe_input(&probe)]})).expect("valid params");
        let call = tokio::spawn(async move { server.extract_batch(Parameters(params)).await });
        let token = probe.token().await;
        assert!(!token.is_cancelled());

        call.abort();

        crate::cancellation::probe::assert_cancelled(&token).await;
    }
}

/// Cross-path proof that the process-wide document slot bounds API sync requests, async jobs and
/// MCP calls together. Runs in a child process because the semaphore is initialized once per
/// process from the first extraction's thread budget.
#[cfg(all(test, feature = "api"))]
mod document_concurrency_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use rmcp::handler::server::wrapper::Parameters;
    use tower::ServiceExt;

    use super::XbergMcp;
    use crate::core::config::{ConcurrencyConfig, ExtractionConfig};
    use crate::plugins::{Plugin, PostProcessor, ProcessingStage, register_post_processor};
    use crate::types::ExtractedDocument;

    const CASE: &str = "XBERG_DOCUMENT_CONCURRENCY_CASE";
    const CHILD: &str = "mcp::server::document_concurrency_tests::document_slot_is_shared_across_paths_child";

    struct ConcurrencyProbe {
        calls: AtomicUsize,
        active: AtomicUsize,
        max: AtomicUsize,
        release: AtomicBool,
    }

    impl ConcurrencyProbe {
        fn new() -> Self {
            Self {
                calls: AtomicUsize::new(0),
                active: AtomicUsize::new(0),
                max: AtomicUsize::new(0),
                release: AtomicBool::new(false),
            }
        }
    }

    impl Plugin for ConcurrencyProbe {
        fn name(&self) -> &str {
            "document-concurrency-probe"
        }
    }

    #[async_trait::async_trait]
    impl PostProcessor for ConcurrencyProbe {
        async fn process(&self, result: &mut ExtractedDocument, _config: &ExtractionConfig) -> crate::Result<()> {
            if !result.content.contains("concurrency-probe") {
                return Ok(());
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max.fetch_max(now, Ordering::SeqCst);
            while !self.release.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            self.active.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        }

        fn processing_stage(&self) -> ProcessingStage {
            ProcessingStage::Early
        }

        fn should_process(&self, result: &ExtractedDocument, _config: &ExtractionConfig) -> bool {
            result.content.contains("concurrency-probe")
        }
    }

    #[test]
    fn document_slot_is_shared_across_paths() {
        crate::utils::test_support::run_child_test(CHILD, CASE, "document-slot", |_| {});
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "run in an isolated subprocess by document_slot_is_shared_across_paths"]
    async fn document_slot_is_shared_across_paths_child() {
        if crate::utils::test_support::child_test_root(CASE).is_none() {
            return;
        }
        crate::configure_runtime(&ConcurrencyConfig {
            max_threads: Some(1),
            max_concurrent_ocr: None,
        })
        .expect("one document slot");
        let probe = Arc::new(ConcurrencyProbe::new());
        register_post_processor(Arc::new(ProbeHandle(Arc::clone(&probe)))).expect("register probe");

        let config = ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };
        let router =
            crate::api::router(config.clone(), crate::ServerConfig::default()).expect("valid server configuration");
        let mcp = XbergMcp::with_config(config);

        let api_sync = {
            let router = router.clone();
            tokio::spawn(async move {
                router
                    .oneshot(
                        Request::builder()
                            .method("POST")
                            .uri("/v2/extract")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                r#"{"inputs":[{"kind":"text","text":"concurrency-probe api","mime_type":"text/plain"}]}"#,
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .status()
            })
        };
        wait_until(|| probe.calls.load(Ordering::SeqCst) == 1).await;

        let mcp_call = {
            let mcp = mcp.clone();
            tokio::spawn(async move {
                let params = crate::mcp::params::ExtractParams {
                    input: serde_json::json!({
                        "kind": "bytes",
                        "bytes": b"concurrency-probe mcp".to_vec(),
                        "mime_type": "text/plain"
                    }),
                    config: None,
                    pdf_password: None,
                    response_format: None,
                    max_output_chars: None,
                };
                mcp.extract(Parameters(params)).await.map(|_| ())
            })
        };
        let async_job_id = {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v2/extract-async")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            r#"{"inputs":[{"kind":"text","text":"concurrency-probe async","mime_type":"text/plain"}]}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::ACCEPTED);
            let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            value["job_id"].as_str().expect("job_id").to_string()
        };
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            probe.active.load(Ordering::SeqCst),
            1,
            "MCP and async job must wait for the one document slot the API request holds"
        );
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        probe.release.store(true, Ordering::SeqCst);

        assert_eq!(api_sync.await.unwrap(), StatusCode::OK);
        mcp_call.await.unwrap().expect("MCP extraction succeeds");
        wait_for_job(&router, &async_job_id).await;
        assert_eq!(probe.calls.load(Ordering::SeqCst), 3, "all three paths ran");
        assert_eq!(
            probe.max.load(Ordering::SeqCst),
            1,
            "the process-wide document slot bounds all extraction paths together"
        );
    }

    /// A thin post-processor forwarding to the shared probe so the registered plugin owns an `Arc`
    /// without duplicating its counters.
    struct ProbeHandle(Arc<ConcurrencyProbe>);

    impl Plugin for ProbeHandle {
        fn name(&self) -> &str {
            "document-concurrency-probe"
        }
    }

    #[async_trait::async_trait]
    impl PostProcessor for ProbeHandle {
        async fn process(&self, result: &mut ExtractedDocument, config: &ExtractionConfig) -> crate::Result<()> {
            self.0.process(result, config).await
        }

        fn processing_stage(&self) -> ProcessingStage {
            ProcessingStage::Early
        }

        fn should_process(&self, result: &ExtractedDocument, config: &ExtractionConfig) -> bool {
            self.0.should_process(result, config)
        }
    }

    async fn wait_until(mut condition: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !condition() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("condition must hold before timeout");
    }

    async fn wait_for_job(router: &axum::Router, job_id: &str) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let response = router
                    .clone()
                    .oneshot(
                        Request::builder()
                            .uri(format!("/v2/jobs/{job_id}"))
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
                let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
                if value["state"] == "completed" {
                    return;
                }
                assert_ne!(value["state"], "failed", "{value}");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("async job must complete");
    }
}

/// Proves `XbergMcp::new` applies the `concurrency` section of a discovered config file.
#[cfg(test)]
mod discovered_runtime_tests {
    use super::XbergMcp;

    const CASE: &str = "XBERG_MCP_DISCOVERED_RUNTIME_CASE";
    const CHILD: &str = "mcp::server::discovered_runtime_tests::discovered_runtime_child";

    #[test]
    fn mcp_applies_the_concurrency_section_of_a_discovered_file() {
        let dir = tempfile::tempdir().expect("temporary directory");
        std::fs::write(dir.path().join("xberg.toml"), "[concurrency]\nmax_threads = 2\n").expect("write the config");
        crate::utils::test_support::run_child_test(CHILD, CASE, "discovered-runtime", |command| {
            command.current_dir(dir.path());
        });
    }

    #[test]
    #[ignore = "run in an isolated subprocess by mcp_applies_the_concurrency_section_of_a_discovered_file"]
    fn discovered_runtime_child() {
        if crate::utils::test_support::child_test_root(CASE).is_none() {
            return;
        }
        XbergMcp::new().expect("server from the discovered config");

        assert_eq!(crate::core::config::concurrency::resolve_thread_budget(None), 2);
    }
}

/// Proves the MCP server reads `XBERG_MAX_INPUTS_PER_REQUEST` when it is constructed and applies
/// it to `extract_batch`, matching the REST policy.
#[cfg(all(test, feature = "api"))]
mod max_inputs_env_tests {
    use rmcp::handler::server::wrapper::Parameters;

    use super::XbergMcp;
    use crate::ExtractionConfig;

    const CASE: &str = "XBERG_MCP_MAX_INPUTS_ENV_CASE";
    const CHILD: &str = "mcp::server::max_inputs_env_tests::max_inputs_env_child";

    #[test]
    fn mcp_batch_respects_max_inputs_per_request_env() {
        crate::utils::test_support::run_child_test(CHILD, CASE, "max-inputs", |command| {
            command.env("XBERG_MAX_INPUTS_PER_REQUEST", "2");
        });
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess by mcp_batch_respects_max_inputs_per_request_env"]
    async fn max_inputs_env_child() {
        if crate::utils::test_support::child_test_root(CASE).is_none() {
            return;
        }
        let server = XbergMcp::with_config(ExtractionConfig {
            use_cache: false,
            ..Default::default()
        });
        let inputs = |count: usize| {
            (0..count)
                .map(|index| {
                    serde_json::json!({
                        "kind": "bytes",
                        "bytes": [65 + index as u8],
                        "mime_type": "text/plain"
                    })
                })
                .collect()
        };
        let at_cap = crate::mcp::params::ExtractBatchParams {
            inputs: inputs(2),
            config: None,
            pdf_password: None,
            response_format: None,
            max_output_chars: None,
        };
        server
            .extract_batch(Parameters(at_cap))
            .await
            .expect("two inputs fit the configured cap");
        let over_cap = crate::mcp::params::ExtractBatchParams {
            inputs: inputs(3),
            config: None,
            pdf_password: None,
            response_format: None,
            max_output_chars: None,
        };
        let error = server
            .extract_batch(Parameters(over_cap))
            .await
            .expect_err("three inputs exceed the configured cap");
        assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        assert_eq!(error.message, "Too many inputs: 3 exceeds the limit of 2 per request");
    }
}
