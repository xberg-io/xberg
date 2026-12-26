//! API server startup functions.

use std::{future::Future, sync::Arc};

use axum::Router;
use tokio::net::TcpListener;

use crate::{
    ExtractionConfig, Result,
    core::{ServerConfig, server_config::env},
    extractors,
    plugins::startup_validation::validate_plugins_at_startup,
};

use super::{
    auth::ApiAuth,
    connections::{DRAIN_DEADLINE, HEADER_READ_TIMEOUT, serve_connections, shutdown_signal},
    readiness::{Readiness, families_from_selection, spawn_warming, warm_family},
    router::router_with_readiness,
};

/// Serve the REST router under the server's header-read timeout and drain deadline.
async fn serve_rest(listener: TcpListener, app: Router, shutdown: impl Future<Output = ()> + Send) {
    serve_connections(listener, app, HEADER_READ_TIMEOUT, DRAIN_DEADLINE, shutdown).await;
}

/// [`serve_rest`] until `shutdown` resolves or `warming` fails. A failed warm-up drains the open
/// connections like a shutdown and is returned.
async fn serve_until_shutdown(
    listener: TcpListener,
    app: Router,
    warming: impl Future<Output = Result<()>> + Send,
    shutdown: impl Future<Output = ()> + Send,
) -> Result<()> {
    let mut served = Ok(());
    serve_rest(listener, app, async {
        let warm_failure = async {
            match warming.await {
                Ok(()) => std::future::pending().await,
                Err(error) => error,
            }
        };
        tokio::select! {
            () = shutdown => {}
            error = warm_failure => {
                tracing::error!(%error, "stopping the server");
                served = Err(error);
            }
        }
    })
    .await;
    served
}

/// Run the REST API server until SIGTERM, Ctrl-C or a failed startup warm-up.
///
/// Every setting comes from the arguments. No config file is read and no setting is taken from
/// the environment, so call [`ServerConfig::apply_env_overrides`] first for `XBERG_API_TOKEN` and
/// the other `XBERG_*` settings. If `XBERG_API_TOKEN` is set and `server` holds neither a token nor
/// `allow_unauthenticated`, the server refuses to start.
///
/// Every route except `GET /health`, `GET /ready` and `/admin/*` requires `server.api_token` when it is set; the
/// `/admin` routes require `server.admin_token` and answer 403 while it is unset. The model families of `server.warm`
/// load in the background and `GET /ready` answers 503 until then. If one fails, the server stops with that error.
///
/// `server.host` is an IP address or a name the system resolves; the first of its addresses that
/// can be bound is used.
///
/// # Arguments
///
/// * `extraction` - Default extraction configuration for all requests
/// * `server` - Server configuration including host, port, CORS, limits and tokens
///
/// # Errors
///
/// Fails when `XBERG_API_TOKEN` was not applied to `server`, when the host does not resolve, when either token cannot be sent in a header, when the
/// host has a non-loopback address and there is neither an API token nor `allow_unauthenticated`, when
/// `server.warm` names a family this build cannot warm, when no address can be bound, or with
/// [`XbergError::AsyncRuntime`](crate::XbergError::AsyncRuntime) when the startup warm-up fails.
///
/// # Examples
///
/// ```no_run
/// use xberg::{ExtractionConfig, ServerConfig, api::serve};
///
/// #[tokio::main]
/// async fn main() -> xberg::Result<()> {
///     let mut server = ServerConfig::default();
///     server.port = 3000;
///     server.apply_env_overrides()?;
///
///     serve(ExtractionConfig::default(), server).await
/// }
/// ```
#[cfg_attr(alef, alef(skip))]
pub async fn serve(extraction: ExtractionConfig, server: ServerConfig) -> Result<()> {
    env::check_unapplied_tokens(&server, &env::process_env)?;
    let auth = ApiAuth::from_server(&server);
    auth.validate()?;
    let addresses = auth.bind_addresses(&server.host, server.port)?;
    tracing::info!(config = ?server, "Server configuration");

    let warm_families = families_from_selection(&server.warm, &extraction)?;
    let readiness = if warm_families.is_empty() {
        Readiness::ready()
    } else {
        Readiness::warming()
    };
    let warm_config = Arc::new(extraction.clone());
    let app = router_with_readiness(extraction, server.clone(), readiness.clone());

    extractors::ensure_initialized()?;
    validate_plugins_at_startup()?;

    let listener = TcpListener::bind(addresses.as_slice())
        .await
        .map_err(crate::XbergError::from)?;

    tracing::info!(
        "Starting Xberg API server on http://{} (request_body_limit={} MB, multipart_field_limit={} MB)",
        listener.local_addr().map_err(crate::XbergError::from)?,
        server.max_request_body_mb(),
        server.max_multipart_field_mb()
    );

    let warming =
        (!warm_families.is_empty()).then(|| spawn_warming(warm_families, warm_config, readiness, warm_family));
    let warming = async move {
        match warming {
            Some(warming) => warming.await,
            None => Ok(()),
        }
    };

    serve_until_shutdown(listener, app, warming, shutdown_signal()).await
}

#[cfg(test)]
mod tests {
    use std::{net::SocketAddr, sync::Arc, time::Duration};

    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::{Notify, oneshot};
    use tokio::time::Instant;

    use super::*;
    use crate::XbergError;
    use crate::api::readiness::WarmFamily;

    async fn serve_with_warm_up(
        readiness: &Readiness,
        warm: impl Fn(WarmFamily, &ExtractionConfig) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let (listener, _) = bind().await;
        let warming = spawn_warming(
            vec![WarmFamily::Layout],
            Arc::new(ExtractionConfig::default()),
            readiness.clone(),
            warm,
        );
        let server = serve_until_shutdown(listener, Router::new(), warming, std::future::pending());
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("a failed warm-up must stop the server")
    }

    #[tokio::test]
    async fn should_stop_the_server_when_a_family_fails_to_warm() {
        let readiness = Readiness::warming();

        let error = serve_with_warm_up(&readiness, |_, _| Err(XbergError::Other("no model".to_string())))
            .await
            .expect_err("the warm-up fails");

        assert_eq!(
            error.to_string(),
            "Runtime error: startup warm-up failed for Layout: no model"
        );
        assert!(!readiness.is_ready());
    }

    #[tokio::test]
    async fn should_stop_the_server_when_the_warm_up_panics() {
        let readiness = Readiness::warming();

        let error = serve_with_warm_up(&readiness, |_, _| panic!("warm-up panic"))
            .await
            .expect_err("the warm-up panics");

        let message = error.to_string();
        assert!(
            message.starts_with("Runtime error: startup warm-up failed: "),
            "{message}"
        );
        assert!(!readiness.is_ready());
    }

    #[tokio::test]
    async fn should_keep_serving_after_the_warm_up_succeeds() {
        let (listener, _) = bind().await;
        let readiness = Readiness::warming();
        let warming = spawn_warming(
            vec![WarmFamily::Layout],
            Arc::new(ExtractionConfig::default()),
            readiness.clone(),
            |_, _| Ok(()),
        );
        let (stop, stopped) = oneshot::channel::<()>();
        let server = tokio::spawn(serve_until_shutdown(listener, Router::new(), warming, async {
            let _ = stopped.await;
        }));

        tokio::time::timeout(Duration::from_secs(5), async {
            while !readiness.is_ready() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the gate opens");
        assert!(!server.is_finished());
        stop.send(()).unwrap();

        assert!(server.await.unwrap().is_ok());
    }

    const TOKEN_CHILD_CASE: &str = "XBERG_STARTUP_TOKEN_CHILD_CASE";

    #[test]
    fn should_refuse_to_serve_without_the_token_the_environment_sets() {
        let module = module_path!().strip_prefix("xberg::").expect("crate module prefix");
        let test = format!("{module}::unapplied_token_child");
        crate::utils::test_support::run_child_test(&test, TOKEN_CHILD_CASE, "token", |command| {
            command.env("XBERG_API_TOKEN", "s3cret-token");
        });
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess"]
    async fn unapplied_token_child() {
        if crate::utils::test_support::child_test_root(TOKEN_CHILD_CASE).is_none() {
            return;
        }
        let server = ServerConfig {
            port: 0,
            ..ServerConfig::default()
        };

        let error = tokio::time::timeout(Duration::from_secs(30), serve(ExtractionConfig::default(), server))
            .await
            .expect("serve must refuse instead of listening")
            .expect_err("the token was not applied")
            .to_string();

        assert!(
            error.starts_with("Validation error: XBERG_API_TOKEN is set but"),
            "{error}"
        );
        assert!(!error.contains("s3cret-token"), "{error}");
    }

    async fn bind() -> (TcpListener, SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        (listener, address)
    }

    #[tokio::test]
    async fn should_close_a_rest_connection_after_the_header_read_timeout() {
        let (listener, address) = bind().await;
        let app = Router::new().route("/", get(|| async {}));
        let server = tokio::spawn(serve_rest(listener, app, std::future::pending()));
        let mut client = TcpStream::connect(address).await.unwrap();
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut response = [0_u8; 1024];
        assert!(client.read(&mut response).await.unwrap() > 0);

        // The connection now waits for the headers of its next request. Virtual time is advanced by hand:
        // left paused over a socket read, the clock can reach a timeout before the FIN is readable.
        tokio::time::pause();
        tokio::time::advance(HEADER_READ_TIMEOUT - Duration::from_secs(1)).await;
        tokio::time::resume();
        let early = tokio::time::timeout(Duration::from_millis(200), client.read(&mut response)).await;
        assert!(early.is_err(), "the connection must stay open until the timeout");

        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(2)).await;
        tokio::time::resume();
        let mut rest = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut rest))
            .await
            .expect("the server must close the connection")
            .unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn should_end_the_rest_server_at_the_drain_deadline() {
        let (listener, address) = bind().await;
        let entered = Arc::new(Notify::new());
        let app = {
            let entered = Arc::clone(&entered);
            Router::new().route(
                "/slow",
                get(move || {
                    let entered = Arc::clone(&entered);
                    async move {
                        entered.notify_one();
                        tokio::time::sleep(Duration::from_secs(3600)).await;
                    }
                }),
            )
        };
        let (stop, stopped) = oneshot::channel::<()>();
        let server = tokio::spawn(serve_rest(listener, app, async {
            let _ = stopped.await;
        }));
        let mut client = TcpStream::connect(address).await.unwrap();
        client
            .write_all(b"GET /slow HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        entered.notified().await;

        tokio::time::pause();
        let started = Instant::now();
        stop.send(()).unwrap();
        server.await.unwrap();

        assert_eq!(started.elapsed().as_secs(), 30);
    }
}
