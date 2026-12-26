//! Server command - Start API and MCP servers
//!
//! This module provides commands for starting the Xberg API server
//! and the MCP (Model Context Protocol) server.

use anyhow::Result;

#[cfg(any(feature = "api", feature = "mcp"))]
use crate::exit::{CliError, CliExit, ExitWith};

/// How long process exit waits for blocking work after a server has stopped. Dropping a runtime
/// waits without limit, which would undo the server's shutdown deadline. ~keep
#[cfg(any(feature = "api", feature = "mcp"))]
const RUNTIME_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// Run `server` to its end, then shut `runtime` down within [`RUNTIME_SHUTDOWN_TIMEOUT`].
#[cfg(any(feature = "api", feature = "mcp"))]
fn run_server<F: std::future::Future>(runtime: tokio::runtime::Runtime, server: F) -> F::Output {
    let served = runtime.block_on(server);
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
    served
}

/// Label `serve` gives an invalid warm selection, which it cannot tell apart from a flag's.
#[cfg(feature = "api")]
const CONFIGURED_WARM_LABEL: &str = "server.warm (XBERG_WARM)";

/// Put the `serve` flags over the settings of the file and the environment. An empty `--warm`
/// disables startup warming.
#[cfg(feature = "api")]
fn apply_serve_flags(server: &mut xberg::ServerConfig, host: Option<String>, port: Option<u16>, warm: Option<&str>) {
    if let Some(host) = host {
        server.host = host;
    }
    if let Some(port) = port {
        server.port = port;
    }
    if let Some(warm) = warm {
        server.warm = warm
            .split(',')
            .map(str::trim)
            .filter(|family| !family.is_empty())
            .map(str::to_string)
            .collect();
    }
}

/// Execute API server command
#[cfg(feature = "api")]
pub fn serve_command(
    cli_host: Option<String>,
    cli_port: Option<u16>,
    cli_warm: Option<String>,
    extraction_config: xberg::ExtractionConfig,
    config_path: Option<std::path::PathBuf>,
) -> Result<()> {
    use anyhow::Context;
    use xberg::ServerConfig;

    let mut server_config = if let Some(path) = &config_path {
        ServerConfig::from_file(path)
            .with_context(|| {
                format!(
                    "Failed to load server configuration from '{}'. \
                 Ensure the file contains valid server settings under [server] section or at root level.",
                    path.display()
                )
            })
            .exit_with(CliExit::InvalidConfig)?
    } else {
        ServerConfig::default()
    };

    server_config.apply_env_overrides().exit_with(CliExit::InvalidConfig)?;

    apply_serve_flags(&mut server_config, cli_host, cli_port, cli_warm.as_deref());

    tracing::info!("Starting Xberg API server on http://{}", server_config.listen_addr());

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .max_blocking_threads(xberg::core::runtime::blocking_thread_limit())
        .thread_stack_size(crate::commands::extract::RUNTIME_WORKER_STACK_SIZE_BYTES)
        .build()?;
    let served = run_server(rt, xberg::api::serve(extraction_config, server_config.clone()));
    served.map_err(|error| {
        if let xberg::XbergError::Validation { message, .. } = &error
            && cli_warm.is_some()
            && message.starts_with(CONFIGURED_WARM_LABEL)
        {
            CliError::tagged(
                CliExit::Usage,
                anyhow::anyhow!(message.replacen(CONFIGURED_WARM_LABEL, "--warm", 1)),
            )
        } else if matches!(&error, xberg::XbergError::Validation { message, .. } if message.starts_with("Refusing to bind"))
        {
            CliError::tagged(CliExit::InvalidConfig, anyhow::anyhow!(error))
        } else if matches!(&error, xberg::XbergError::AsyncRuntime { .. }) {
            // A failed warm-up comes after the bind, so the hint below about the port does not apply. ~keep
            anyhow::anyhow!(error)
        } else {
            let invalid_config = matches!(&error, xberg::XbergError::Validation { .. });
            let error = anyhow::Error::new(error).context(format!(
                "Failed to start API server on {}. Ensure the port is not already in use and you have permission to bind to this address.",
                server_config.listen_addr()
            ));
            if invalid_config {
                CliError::tagged(CliExit::InvalidConfig, error)
            } else {
                error
            }
        }
    })?;

    Ok(())
}

/// Transport the MCP server speaks, for `--transport`.
#[cfg(feature = "mcp")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum McpTransport {
    /// JSON-RPC over stdin and stdout.
    Stdio,
    /// Streamable HTTP on --host and --port.
    Http,
}

/// HTTP transport settings for [`mcp_command`], bundled so the command function itself
/// stays within the CLI's parameter-count limit. Only read for [`McpTransport::Http`];
/// the stdio transport accepts and ignores them, so the CLI surface stays uniform across
/// builds regardless of whether the `mcp-http` feature is enabled. Without `mcp-http` the
/// fields are never read, so `dead_code` is allowed for that build only. ~keep
#[cfg(feature = "mcp")]
#[cfg_attr(not(feature = "mcp-http"), allow(dead_code))]
pub struct McpTransportOptions {
    pub host: String,
    pub port: u16,
}

/// The error of an MCP server that did not run, with the exit code of its cause.
#[cfg(feature = "mcp")]
fn mcp_server_error(context: &str, error: &(dyn std::error::Error + Send + Sync + 'static)) -> anyhow::Error {
    let code = match error.downcast_ref::<xberg::XbergError>() {
        Some(xberg::XbergError::Validation { .. }) => CliExit::InvalidConfig,
        Some(xberg::XbergError::MissingDependency(_)) => CliExit::MissingDependency,
        _ => CliExit::Failure,
    };
    CliError::tagged(code, anyhow::anyhow!("{context}: {error}"))
}

/// Execute MCP server command
///
/// `settings` are the `[mcp]` settings from [`resolve_mcp_settings`].
#[cfg(feature = "mcp")]
#[cfg_attr(not(feature = "mcp-http"), allow(unused_variables))]
pub fn mcp_command(
    config: xberg::ExtractionConfig,
    transport: McpTransport,
    settings: xberg::mcp::McpConfig,
    http_options: McpTransportOptions,
) -> Result<()> {
    tracing::debug!(?transport, "Starting Xberg MCP server");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .max_blocking_threads(xberg::core::runtime::blocking_thread_limit())
        .thread_stack_size(crate::commands::extract::RUNTIME_WORKER_STACK_SIZE_BYTES)
        .build()?;

    match transport {
        McpTransport::Stdio => {
            let served = run_server(rt, xberg::mcp::start_mcp_server_with_settings(config, settings));
            served.map_err(|e| mcp_server_error("Failed to start MCP server", e.as_ref()))?;
        }
        McpTransport::Http => {
            #[cfg(not(feature = "mcp-http"))]
            {
                anyhow::bail!(
                    "HTTP transport requires 'mcp-http' feature. \
                     Rebuild with: cargo build --features mcp-http"
                );
            }

            #[cfg(feature = "mcp-http")]
            {
                let McpTransportOptions { host, port } = http_options;
                tracing::debug!("Starting MCP server on http://{}:{}", host, port);
                let served = run_server(
                    rt,
                    xberg::mcp::start_mcp_server_http_with_settings(&host, port, config, settings),
                );
                served.map_err(|e| {
                    mcp_server_error(&format!("Failed to start MCP server on {host}:{port}"), e.as_ref())
                })?;
            }
        }
    }

    Ok(())
}

/// Resolve the MCP server settings.
///
/// `allowed_hosts`: `--allowed-host` > `XBERG_MCP_ALLOWED_HOSTS` > `[mcp] allowed_hosts` >
/// loopback only. `roots`: `XBERG_MCP_ROOTS` > `[mcp] roots` > the working directory.
/// `allow_local_uri_inputs`: `XBERG_MCP_ALLOW_LOCAL_URI_INPUTS` > `[mcp]` > off.
///
/// The `[mcp]` table is read only from a file named with `--config`, never from a discovered
/// one, so a file found in a project directory cannot widen what the server accepts or reads.
///
/// # Errors
///
/// Returns an error if `config_path` is set but the file cannot be read or parsed.
#[cfg(feature = "mcp")]
pub fn resolve_mcp_settings(
    cli_hosts: &[String],
    config_path: Option<&std::path::Path>,
) -> Result<xberg::mcp::McpConfig> {
    use anyhow::Context;

    let file = match config_path {
        Some(path) => xberg::mcp::read_mcp_config_from_file(path)
            .with_context(|| format!("Failed to read MCP settings from config file '{}'", path.display()))
            .exit_with(CliExit::InvalidConfig)?,
        None => xberg::mcp::McpConfig::default(),
    };
    Ok(layer_mcp_settings(cli_hosts, file, |name| std::env::var_os(name)))
}

/// Apply the precedence of [`resolve_mcp_settings`]: the variables of `env` over `file`, and
/// the hosts of the command line over both.
#[cfg(feature = "mcp")]
fn layer_mcp_settings(
    cli_hosts: &[String],
    mut file: xberg::mcp::McpConfig,
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> xberg::mcp::McpConfig {
    file.apply_env_overrides_from(env);
    file.allowed_hosts = xberg::mcp::resolve_extra_allowed_hosts(cli_hosts, None, &file.allowed_hosts);
    file
}

#[cfg(all(test, feature = "mcp"))]
mod tests {
    use std::path::PathBuf;

    use xberg::mcp::McpConfig;

    use super::*;

    fn settings(hosts: &[&str], roots: &[&str]) -> McpConfig {
        McpConfig {
            allowed_hosts: hosts.iter().map(ToString::to_string).collect(),
            roots: roots.iter().map(PathBuf::from).collect(),
            ..McpConfig::default()
        }
    }

    #[test]
    fn should_take_mcp_roots_from_the_environment_before_the_config_file() {
        let file = settings(&["file.example.com"], &["/srv/file"]);

        let from_env = layer_mcp_settings(&[], file.clone(), |name| {
            (name == "XBERG_MCP_ROOTS").then(|| "/srv/env".into())
        });
        let from_file = layer_mcp_settings(&[], file, |_| None);

        assert_eq!(from_env, settings(&["file.example.com"], &["/srv/env"]));
        assert_eq!(from_file, settings(&["file.example.com"], &["/srv/file"]));
    }

    #[test]
    fn should_read_mcp_roots_from_the_named_config_file() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("xberg.toml");
        std::fs::write(&path, "[mcp]\nroots = [\"/srv/documents\"]\n").expect("write config");
        let file = xberg::mcp::read_mcp_config_from_file(&path).expect("readable config");

        let resolved = layer_mcp_settings(&[], file, |_| None);

        assert_eq!(resolved, settings(&[], &["/srv/documents"]));
        assert!(resolve_mcp_settings(&[], Some(&directory.path().join("missing.toml"))).is_err());
    }
}

#[cfg(all(test, feature = "api"))]
mod serve_flag_tests {
    use xberg::ServerConfig;

    use super::*;

    #[test]
    fn should_put_the_serve_flags_over_the_configured_settings() {
        let configured = || ServerConfig {
            host: "127.0.0.2".to_string(),
            port: 9000,
            warm: vec!["layout".to_string()],
            ..ServerConfig::default()
        };
        let apply = |host: Option<&str>, port, warm| {
            let mut server = configured();
            apply_serve_flags(&mut server, host.map(str::to_string), port, warm);
            (server.host, server.port, server.warm)
        };

        assert_eq!(
            apply(None, None, None),
            ("127.0.0.2".to_string(), 9000, vec!["layout".to_string()])
        );
        assert_eq!(
            apply(Some("127.0.0.3"), Some(9001), Some("layout, embeddings")),
            (
                "127.0.0.3".to_string(),
                9001,
                vec!["layout".to_string(), "embeddings".to_string()]
            )
        );
        assert_eq!(apply(None, None, Some("")).2, Vec::<String>::new());
    }
}

#[cfg(all(test, any(feature = "api", feature = "mcp")))]
mod runtime_tests {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn should_stop_waiting_for_blocking_work_after_the_shutdown_timeout() {
        let runtime = tokio::runtime::Builder::new_multi_thread().build().expect("runtime");
        let (release, released) = mpsc::channel::<()>();
        let (started, running) = mpsc::channel::<()>();
        let server = async move {
            tokio::task::spawn_blocking(move || {
                started.send(()).expect("the test is waiting");
                let _ = released.recv_timeout(Duration::from_secs(60));
            });
            running.recv().expect("the blocking task starts");
            7
        };

        let begun = Instant::now();
        let served = run_server(runtime, server);
        let waited = begun.elapsed();
        drop(release);

        assert_eq!(served, 7);
        assert!(waited >= RUNTIME_SHUTDOWN_TIMEOUT, "returned after {waited:?}");
        assert!(waited < Duration::from_secs(30), "waited {waited:?} for blocking work");
    }
}
