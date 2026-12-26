//! Server configuration for the Xberg API.
//!
//! This module provides the `ServerConfig` struct for managing API server settings
//! including host, port, CORS, and upload size limits. Configuration can be loaded
//! from TOML, YAML, or JSON files and can be overridden by environment variables.
//!
//! # Features
//!
//! - **Multi-format support**: Load configuration from TOML, YAML, or JSON files
//! - **Environment overrides**: All settings can be overridden via environment variables
//! - **Sensible defaults**: All fields have reasonable defaults matching current behavior
//! - **Deny-by-default CORS**: no cross-origin access unless origins are listed (`*` allows all)
//!
//! # Example
//!
//! ```rust,no_run
//! use xberg::core::ServerConfig;
//!
//! # fn example() -> xberg::Result<()> {
//! // Create with defaults
//! let mut config = ServerConfig::default();
//!
//! // Or load from file
//! let mut config = ServerConfig::from_file("xberg.toml")?;
//!
//! // Apply environment variable overrides
//! config.apply_env_overrides()?;
//!
//! # Ok(())
//! # }
//! ```

use crate::Result;
use crate::core::config::request_limits::DEFAULT_MAX_INPUTS;
use crate::core::mcp_config::McpConfig;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub(crate) mod env;
mod loader;
mod validation;

#[cfg(test)]
mod tests;

/// Default host address for API server
const DEFAULT_HOST: &str = "127.0.0.1";

/// Default port for API server
const DEFAULT_PORT: u16 = 8000;

/// Default maximum request body size: 100 MB
const DEFAULT_MAX_REQUEST_BODY_BYTES: usize = 104_857_600;

/// Default maximum multipart field size: 100 MB
const DEFAULT_MAX_MULTIPART_FIELD_BYTES: usize = 104_857_600;

/// Default time limit, in seconds, for `POST /v2/extract-async` jobs: 600 (10 minutes).
///
/// Matches `ExtractionConfig::default_extraction_timeout()`, so a job whose effective config
/// sets no limit times out after the same duration as one that uses the default.
const DEFAULT_JOB_TIMEOUT_SECS: u64 = 600;

/// Default deadline, in seconds, for one extraction request, including its wait for a slot.
const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 300;

/// Default byte budget for the inputs of pending and running async jobs: 1 GiB.
const DEFAULT_MAX_QUEUED_JOB_BYTES: usize = 1024 * 1024 * 1024;

/// Whether clients can send `token` in a header: they can only send printable ASCII.
#[cfg(feature = "api-types")]
pub(crate) fn token_is_sendable(token: &str) -> bool {
    token.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

#[cfg(feature = "api-types")]
fn set_token(token: &Option<String>) -> Option<&str> {
    token.as_deref().map(str::trim).filter(|token| !token.is_empty())
}

/// API server configuration.
///
/// This struct holds all configuration options for the Xberg API server,
/// including host/port settings, CORS configuration, and upload limits.
///
/// # Defaults
///
/// - `host`: "127.0.0.1" (localhost only)
/// - `port`: 8000
/// - `cors_origins`: empty vector (denies cross-origin requests)
/// - `max_request_body_bytes`: 104_857_600 (100 MB)
/// - `max_multipart_field_bytes`: 104_857_600 (100 MB)
/// - `job_timeout_secs`: 600 (10 minutes)
/// - `max_concurrent_requests`: `None` (twice the CPU count, between 4 and 32)
/// - `request_timeout_secs`: 300
/// - `max_inputs_per_request`: 64
/// - `max_queued_job_bytes`: 1_073_741_824 (1 GiB)
/// - `warm`: empty; `allow_*`: `false`; `api_token` and `admin_token`: `None`
///
/// The server functions that take a `ServerConfig` read no environment variable: call
/// [`Self::apply_env_overrides`] first for the `XBERG_*` settings, including the API and admin tokens.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    /// Server host address (e.g., "127.0.0.1", "0.0.0.0")
    #[serde(default = "default_host")]
    pub host: String,

    /// Server port number
    #[serde(default = "default_port")]
    pub port: u16,

    /// CORS allowed origins. Empty vector means no cross-origin access.
    ///
    /// Populate with specific origins (e.g., `"https://example.com"`) to allow only
    /// those origins. The entry `"*"` allows every origin.
    #[serde(default)]
    pub cors_origins: Vec<String>,

    /// Maximum size of request body in bytes (default: 100 MB)
    #[serde(default = "default_max_request_body_bytes")]
    pub max_request_body_bytes: usize,

    /// Maximum size of multipart fields in bytes (default: 100 MB)
    #[serde(default = "default_max_multipart_field_bytes")]
    pub max_multipart_field_bytes: usize,

    /// Longest time, in seconds, an async API job may run (default: 600, 10 minutes).
    ///
    /// A shorter `extraction_timeout_secs` in the effective config applies instead; a longer
    /// one, or `0`, is replaced by this value. Must be greater than 0.
    #[serde(default = "default_job_timeout_secs")]
    pub job_timeout_secs: u64,

    /// Most requests processed at once. `None` is twice the CPU count, between 4 and 32;
    /// `0` is unlimited.
    #[cfg_attr(alef, alef(skip))]
    #[serde(default)]
    pub max_concurrent_requests: Option<usize>,

    /// Deadline, in seconds, of one extraction request (default: 300). `0` is unlimited.
    #[cfg_attr(alef, alef(skip))]
    #[serde(default = "default_request_timeout_secs")]
    pub request_timeout_secs: u64,

    /// Most inputs one request may carry (default: 64). `0` is unlimited.
    #[cfg_attr(alef, alef(skip))]
    #[serde(default = "default_max_inputs_per_request")]
    pub max_inputs_per_request: usize,

    /// Byte budget for the inputs of pending and running async jobs (default: 1 GiB).
    /// `0` is unlimited.
    #[cfg_attr(alef, alef(skip))]
    #[serde(default = "default_max_queued_job_bytes")]
    pub max_queued_job_bytes: usize,

    /// Model families (`layout`, `embeddings`) to load before the server reports ready.
    #[cfg_attr(alef, alef(skip))]
    #[serde(default)]
    pub warm: Vec<String>,

    /// Whether API callers may read server-local paths and `file://` URIs.
    #[cfg_attr(alef, alef(skip))]
    #[serde(default)]
    pub allow_local_uri_inputs: bool,

    /// Whether the server may bind a non-loopback address without a token.
    #[cfg_attr(alef, alef(skip))]
    #[serde(default)]
    pub allow_unauthenticated: bool,

    /// Whether a remote caller's added or changed LLM stage may run on the server's
    /// environment credentials.
    #[cfg_attr(alef, alef(skip))]
    #[serde(default)]
    pub allow_caller_llm_env_credentials: bool,

    /// Bearer token of the API, set from `XBERG_API_TOKEN` or in code, never from a file.
    #[cfg_attr(alef, alef(skip))]
    #[serde(skip)]
    pub api_token: Option<String>,

    /// Bearer token of the `/admin` routes and of the MCP HTTP tools that change the cache, set
    /// from `XBERG_ADMIN_TOKEN` or in code, never from a file. Without one they are refused.
    #[cfg_attr(alef, alef(skip))]
    #[serde(skip)]
    pub admin_token: Option<String>,

    /// The MCP server settings, read from the top-level `[mcp]` table of a config file.
    #[cfg_attr(alef, alef(skip))]
    #[serde(skip)]
    pub mcp: McpConfig,
}

impl std::fmt::Debug for ServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Destructured so that a new field cannot be left out. ~keep
        let Self {
            host,
            port,
            cors_origins,
            max_request_body_bytes,
            max_multipart_field_bytes,
            job_timeout_secs,
            max_concurrent_requests,
            request_timeout_secs,
            max_inputs_per_request,
            max_queued_job_bytes,
            warm,
            allow_local_uri_inputs,
            allow_unauthenticated,
            allow_caller_llm_env_credentials,
            api_token,
            admin_token,
            mcp,
        } = self;
        f.debug_struct("ServerConfig")
            .field("host", host)
            .field("port", port)
            .field("cors_origins", cors_origins)
            .field("max_request_body_bytes", max_request_body_bytes)
            .field("max_multipart_field_bytes", max_multipart_field_bytes)
            .field("job_timeout_secs", job_timeout_secs)
            .field("max_concurrent_requests", max_concurrent_requests)
            .field("request_timeout_secs", request_timeout_secs)
            .field("max_inputs_per_request", max_inputs_per_request)
            .field("max_queued_job_bytes", max_queued_job_bytes)
            .field("warm", warm)
            .field("allow_local_uri_inputs", allow_local_uri_inputs)
            .field("allow_unauthenticated", allow_unauthenticated)
            .field("allow_caller_llm_env_credentials", allow_caller_llm_env_credentials)
            .field("api_token", &api_token.as_ref().map(|_| "<redacted>"))
            .field("admin_token", &admin_token.as_ref().map(|_| "<redacted>"))
            .field("mcp", mcp)
            .finish()
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
            cors_origins: Vec::new(),
            max_request_body_bytes: default_max_request_body_bytes(),
            max_multipart_field_bytes: default_max_multipart_field_bytes(),
            job_timeout_secs: default_job_timeout_secs(),
            max_concurrent_requests: None,
            request_timeout_secs: default_request_timeout_secs(),
            max_inputs_per_request: default_max_inputs_per_request(),
            max_queued_job_bytes: default_max_queued_job_bytes(),
            warm: Vec::new(),
            allow_local_uri_inputs: false,
            allow_unauthenticated: false,
            allow_caller_llm_env_credentials: false,
            api_token: None,
            admin_token: None,
            mcp: McpConfig::default(),
        }
    }
}

fn default_host() -> String {
    DEFAULT_HOST.to_string()
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn default_max_request_body_bytes() -> usize {
    DEFAULT_MAX_REQUEST_BODY_BYTES
}

fn default_max_multipart_field_bytes() -> usize {
    DEFAULT_MAX_MULTIPART_FIELD_BYTES
}

fn default_job_timeout_secs() -> u64 {
    DEFAULT_JOB_TIMEOUT_SECS
}

fn default_request_timeout_secs() -> u64 {
    DEFAULT_REQUEST_TIMEOUT_SECS
}

fn default_max_inputs_per_request() -> usize {
    DEFAULT_MAX_INPUTS
}

fn default_max_queued_job_bytes() -> usize {
    DEFAULT_MAX_QUEUED_JOB_BYTES
}

/// The addresses `host` names: an IP address, bare or in brackets, or a name the system
/// resolves. Startup binds these and doctor judges them. Resolving blocks the thread.
#[cfg(feature = "api-types")]
pub(crate) fn resolve_host(host: &str, port: u16) -> std::io::Result<Vec<std::net::SocketAddr>> {
    let name = host.trim();
    let name = name
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(name);
    std::net::ToSocketAddrs::to_socket_addrs(&(name, port)).map(Iterator::collect)
}

impl ServerConfig {
    /// The token requests must carry: `api_token` trimmed, a blank one counting as unset.
    #[cfg(feature = "api-types")]
    pub(crate) fn bearer_token(&self) -> Option<&str> {
        set_token(&self.api_token)
    }

    /// The token the admin routes require: `admin_token` trimmed, a blank one counting as unset.
    #[cfg(feature = "api-types")]
    pub(crate) fn admin_bearer_token(&self) -> Option<&str> {
        set_token(&self.admin_token)
    }

    /// Create a new `ServerConfig` with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Validate every network-facing field of this configuration.
    ///
    /// This runs automatically on each load path ([`Self::from_file`], [`Self::from_toml_file`],
    /// [`Self::from_yaml_file`], [`Self::from_json_file`]) and after [`Self::apply_env_overrides`],
    /// so a configuration that reaches the server has already been checked.
    ///
    /// # Errors
    ///
    /// Returns `XbergError::Validation` if `host` is neither an IP address nor a hostname,
    /// if `port` is outside 1-65535, if any `cors_origins` entry is neither `*` nor an
    /// HTTP(S) URL, if either upload limit is zero, or if `job_timeout_secs` is zero.
    pub(crate) fn validate(&self) -> Result<()> {
        validation::validate(self)
    }

    /// Get the server listen address (host:port).
    ///
    /// # Example
    ///
    /// ```rust
    /// use xberg::core::ServerConfig;
    ///
    /// let config = ServerConfig::default();
    /// assert_eq!(config.listen_addr(), "127.0.0.1:8000");
    /// ```
    pub fn listen_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// Check if CORS allows all origins.
    ///
    /// Returns `true` only when `cors_origins` contains the wildcard `"*"`. An empty
    /// list denies cross-origin requests.
    ///
    /// # Example
    ///
    /// ```rust
    /// use xberg::core::ServerConfig;
    ///
    /// let mut config = ServerConfig::default();
    /// assert!(!config.cors_allows_all());
    ///
    /// config.cors_origins.push("*".to_string());
    /// assert!(config.cors_allows_all());
    /// ```
    pub fn cors_allows_all(&self) -> bool {
        self.cors_origins.iter().any(|origin| origin.trim() == "*")
    }

    /// Check if a given origin is allowed by CORS configuration.
    ///
    /// Returns `true` if:
    /// - CORS allows all origins (the list contains `"*"`), or
    /// - The given origin is in the allowed origins list
    ///
    /// # Arguments
    ///
    /// * `origin` - The origin to check (e.g., "<https://example.com>")
    ///
    /// # Example
    ///
    /// ```rust
    /// use xberg::core::ServerConfig;
    ///
    /// let mut config = ServerConfig::default();
    /// assert!(!config.is_origin_allowed("https://example.com"));
    ///
    /// config.cors_origins.push("https://allowed.com".to_string());
    /// assert!(config.is_origin_allowed("https://allowed.com"));
    /// assert!(!config.is_origin_allowed("https://denied.com"));
    /// ```
    pub fn is_origin_allowed(&self, origin: &str) -> bool {
        self.cors_allows_all() || self.cors_origins.iter().any(|allowed| allowed == origin)
    }

    /// Get maximum request body size in megabytes (rounded up).
    ///
    /// # Example
    ///
    /// ```rust
    /// use xberg::core::ServerConfig;
    ///
    /// let mut config = ServerConfig::default();
    /// assert_eq!(config.max_request_body_mb(), 100);
    /// ```
    pub fn max_request_body_mb(&self) -> usize {
        self.max_request_body_bytes.div_ceil(1_048_576)
    }

    /// Get maximum multipart field size in megabytes (rounded up).
    ///
    /// # Example
    ///
    /// ```rust
    /// use xberg::core::ServerConfig;
    ///
    /// let mut config = ServerConfig::default();
    /// assert_eq!(config.max_multipart_field_mb(), 100);
    /// ```
    pub fn max_multipart_field_mb(&self) -> usize {
        self.max_multipart_field_bytes.div_ceil(1_048_576)
    }

    /// Apply environment variable overrides to the configuration.
    ///
    /// Reads the following environment variables and overrides config values if set:
    ///
    /// - `XBERG_HOST` - Server host address
    /// - `XBERG_PORT` - Server port number (parsed as u16)
    /// - `XBERG_CORS_ORIGINS` - Comma-separated list of allowed origins
    /// - `XBERG_MAX_REQUEST_BODY_BYTES` - Max request body size in bytes
    /// - `XBERG_MAX_MULTIPART_FIELD_BYTES` - Max multipart field size in bytes
    /// - `XBERG_JOB_TIMEOUT_SECS` - Async job time limit in seconds
    /// - `XBERG_MAX_CONCURRENT_REQUESTS` - Most requests processed at once
    /// - `XBERG_REQUEST_TIMEOUT_SECS` - Deadline of one extraction request
    /// - `XBERG_MAX_INPUTS_PER_REQUEST` - Most inputs one request may carry
    /// - `XBERG_MAX_QUEUED_JOB_BYTES` - Byte budget of queued async jobs
    /// - `XBERG_WARM` - Comma-separated model families to load at startup
    /// - `XBERG_API_TOKEN` - Bearer token of the API
    /// - `XBERG_ADMIN_TOKEN` - Bearer token of the admin routes
    /// - `XBERG_ALLOW_UNAUTHENTICATED` - Allow a non-loopback bind without a token
    /// - `XBERG_API_ALLOW_LOCAL_URI_INPUTS` - Allow API callers to read server-local files
    /// - `XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS` - Allow caller LLM stages on server credentials
    /// - `XBERG_MCP_ALLOWED_HOSTS`, `XBERG_MCP_ROOTS`, `XBERG_MCP_ALLOW_LOCAL_URI_INPUTS` -
    ///   The `mcp` settings
    ///
    /// Boolean variables are on for `1`, `true`, `yes` and `on`. A request limit that does not
    /// parse keeps the current value and logs a warning.
    ///
    /// The resulting configuration is validated with [`Self::validate`] before it is returned,
    /// so an override that supplies a malformed host, port, CORS origin, upload limit or job
    /// timeout is rejected here rather than when the server binds.
    ///
    /// # Errors
    ///
    /// Returns `XbergError::Validation` if:
    /// - `XBERG_PORT` cannot be parsed as u16
    /// - `XBERG_MAX_REQUEST_BODY_BYTES` cannot be parsed as usize
    /// - `XBERG_MAX_MULTIPART_FIELD_BYTES` cannot be parsed as usize
    /// - `XBERG_JOB_TIMEOUT_SECS` cannot be parsed as u64
    /// - the overridden configuration fails [`Self::validate`]
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use xberg::core::ServerConfig;
    ///
    /// # fn example() -> xberg::Result<()> {
    /// unsafe {
    ///     std::env::set_var("XBERG_HOST", "0.0.0.0");
    ///     std::env::set_var("XBERG_PORT", "3000");
    /// }
    ///
    /// let mut config = ServerConfig::default();
    /// config.apply_env_overrides()?;
    ///
    /// assert_eq!(config.host, "0.0.0.0");
    /// assert_eq!(config.port, 3000);
    /// # Ok(())
    /// # }
    /// ```
    #[cfg_attr(alef, alef(skip))]
    pub fn apply_env_overrides(&mut self) -> Result<()> {
        env::apply_all(self, &env::process_env)?;
        self.validate()
    }

    /// Apply the overrides of the MCP HTTP transport, which takes its bind address as
    /// arguments: the upload limits, the request limits and the access settings.
    ///
    /// # Errors
    ///
    /// Returns `XbergError::Validation` if an upload limit cannot be parsed as usize or is zero.
    #[cfg(feature = "mcp-http")]
    pub(crate) fn apply_mcp_http_env_overrides(&mut self) -> Result<()> {
        env::apply_upload_limits(self, &env::process_env)?;
        env::apply_access_and_limits(self, &env::process_env);
        self.validate()
    }

    /// The defaults with the request limits and access settings of the environment, for an MCP
    /// server started without a `ServerConfig`.
    #[cfg(feature = "mcp")]
    pub(crate) fn mcp_library_defaults() -> Self {
        let mut config = Self::default();
        env::apply_access_and_limits(&mut config, &env::process_env);
        config
    }

    /// Load server configuration from a file.
    ///
    /// Automatically detects the file format based on extension:
    /// - `.toml` - TOML format
    /// - `.yaml` or `.yml` - YAML format
    /// - `.json` - JSON format
    ///
    /// This function handles two config file layouts:
    /// 1. Flat: server keys at root level. Other root keys are skipped, so an extraction-only
    ///    file yields the defaults.
    /// 2. Nested: server keys under a `[server]` section. A value of the wrong type, an unknown
    ///    key or a `server` entry that is not a table is an error.
    ///
    /// # Arguments
    ///
    /// * `path` - Path to the configuration file
    ///
    /// # Errors
    ///
    /// Returns `XbergError::Validation` if:
    /// - File doesn't exist or cannot be read
    /// - File extension is not recognized
    /// - File content is invalid for the detected format
    /// - A server key has the wrong type, or `[server]` holds an unknown key
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use xberg::core::ServerConfig;
    ///
    /// # fn example() -> xberg::Result<()> {
    /// let config = ServerConfig::from_file("xberg.toml")?;
    /// # Ok(())
    /// # }
    /// ```
    #[cfg_attr(alef, alef(skip))]
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let config = loader::from_file(path)?;
        config.validate()?;
        Ok(config)
    }

    /// Load server configuration from a TOML file.
    ///
    /// # Arguments
    ///
    /// * `path` - Path to the TOML file
    ///
    /// # Errors
    ///
    /// Returns `XbergError::Validation` if the file doesn't exist or is invalid TOML.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use xberg::core::ServerConfig;
    ///
    /// # fn example() -> xberg::Result<()> {
    /// let config = ServerConfig::from_toml_file("xberg.toml")?;
    /// # Ok(())
    /// # }
    /// ```
    #[cfg_attr(alef, alef(skip))]
    pub fn from_toml_file(path: impl AsRef<Path>) -> Result<Self> {
        let config = loader::from_toml_file(path)?;
        config.validate()?;
        Ok(config)
    }

    /// Load server configuration from a YAML file.
    ///
    /// # Arguments
    ///
    /// * `path` - Path to the YAML file
    ///
    /// # Errors
    ///
    /// Returns `XbergError::Validation` if the file doesn't exist or is invalid YAML.
    #[cfg_attr(alef, alef(skip))]
    pub fn from_yaml_file(path: impl AsRef<Path>) -> Result<Self> {
        let config = loader::from_yaml_file(path)?;
        config.validate()?;
        Ok(config)
    }

    /// Load server configuration from a JSON file.
    ///
    /// # Arguments
    ///
    /// * `path` - Path to the JSON file
    ///
    /// # Errors
    ///
    /// Returns `XbergError::Validation` if the file doesn't exist or is invalid JSON.
    #[cfg_attr(alef, alef(skip))]
    pub fn from_json_file(path: impl AsRef<Path>) -> Result<Self> {
        let config = loader::from_json_file(path)?;
        config.validate()?;
        Ok(config)
    }
}
